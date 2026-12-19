// SPDX-License-Identifier: GPL-3.0-or-later
//! #686 A1 save coordinator: staged-history markers and native completion receipts.
//!
//! Expected values below are derived from fixture literals, literal wire offsets
//! published in `include/narwhal_save_state_receipts.h`, and independent
//! `narwhal_history_json` header reads -- never from the producer's own constants
//! or expectations.

use narwhal_application_core::narwhal_history_json;
use narwhal_application_core::save_state_receipts::{
    HistoryStateMarkers, SaveStateCaptureV1, SaveStateCompleteV1, autosave_covers_current,
    capture_receipt, close_document, complete_receipt, is_history_modified, read_receipt_bytes,
    release_receipt,
};
use serde_json::{Value, json};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

// Literal C ABI declarations matching `include/narwhal_save_state_receipts.h`.
unsafe extern "C" {
    fn narwhal_save_state_receipts_abi() -> u32;
    fn narwhal_save_state_receipts_capture_v1(
        request: *const SaveStateCaptureV1,
        token: *mut u64,
    ) -> i32;
    fn narwhal_save_state_receipts_complete_v1(request: *const SaveStateCompleteV1) -> i32;
    fn narwhal_save_state_receipts_read_v1(token: u64, output: *mut u8, capacity: usize) -> i64;
    fn narwhal_save_state_receipts_release_v1(token: u64) -> i32;
    fn narwhal_save_state_receipts_close_v1(document_id: *const u8) -> i32;
}

// Literal C header constants (duplicated independently here to verify ABI contract).
const C_ABI_VERSION: u32 = 1;
const C_OK: i32 = 0;
const C_ABSENT: i32 = 1;
const C_INVALID: i32 = 3;
const C_HISTORY_UNKNOWN: i32 = 10;
const C_DUPLICATE: i32 = 15;
const C_BUSY: i32 = 16;
const C_CLOSED: i32 = 17;

const C_JOB_USER: u32 = 1;
const C_JOB_AUTOSAVE: u32 = 2;

const C_PHASE_PENDING: u32 = 1;
const C_PHASE_COMPLETED: u32 = 2;

const C_OUTCOME_NONE: u32 = 0;
const C_OUTCOME_SUCCEEDED: u32 = 1;
const C_OUTCOME_FAILED: u32 = 2;
const C_OUTCOME_CANCELLED: u32 = 3;

const C_DECISION_NONE: u32 = 0;
const C_DECISION_CURRENT_SAVED: u32 = 1;
const C_DECISION_STAGED_ONLY: u32 = 2;
const C_DECISION_STALE_DOCUMENT: u32 = 3;
const C_DECISION_FAILED: u32 = 4;
const C_DECISION_CANCELLED: u32 = 5;

const C_FLAG_STAGED_UNCERTAIN: u32 = 1 << 0;
const C_FLAG_HAS_SAVED_MARKERS: u32 = 1 << 1;
const C_FLAG_SHOULD_MARK_SAVED: u32 = 1 << 2;
const C_FLAG_SHOULD_UPDATE_PATH: u32 = 1 << 3;
const C_FLAG_MODIFIED: u32 = 1 << 4;
const C_FLAG_SAVED_UNCERTAIN: u32 = 1 << 5;
const C_FLAG_CANCELLED_BY_CLOSE: u32 = 1 << 6;
const C_FLAG_AUTOSAVE_MATCHED_AT_COMPLETION: u32 = 1 << 7;

const SENTINEL: u64 = 0xDEAD_BEEF_CAFE_BABEu64;
static NEXT_DOC_SEED: AtomicU64 = AtomicU64::new(1);

fn unique_doc_id(tag: u8) -> [u8; 16] {
    let n = NEXT_DOC_SEED.fetch_add(1, Ordering::Relaxed);
    let mut id = [0u8; 16];
    id[0] = tag;
    id[8..16].copy_from_slice(&n.to_le_bytes());
    id
}

fn history_call(v: Value) -> Value {
    let input = serde_json::to_vec(&v).unwrap();
    let mut out = vec![0u8; 4096];
    let n = unsafe { narwhal_history_json(input.as_ptr(), input.len(), out.as_mut_ptr(), 4096) };
    assert!(n > 0, "{v}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn history_ok(v: Value) -> Value {
    let r = history_call(v);
    assert_eq!(r["status"], "ok", "{r}");
    r
}

struct HistoryFixture {
    id: u64,
}

impl HistoryFixture {
    fn new() -> Self {
        let id = history_ok(json!({"op": "create", "limit": 32}))["result"]["history"]
            .as_u64()
            .unwrap();
        Self { id }
    }

    fn info(&self) -> Value {
        history_ok(json!({"op": "info", "history": self.id}))["info"].clone()
    }

    fn commit_edit(&self, name: &str) -> Value {
        let payload =
            history_ok(json!({"op": "register_payload", "history": self.id}))["result"]["payload"]
                .as_u64()
                .unwrap();
        history_ok(json!({"op": "begin", "history": self.id, "name": name}));
        history_ok(json!({"op": "capture", "history": self.id, "payload": payload}));
        history_ok(json!({"op": "end", "history": self.id}))["info"].clone()
    }

    fn navigate(&self, direction: &str) -> Value {
        let current =
            history_ok(json!({"op": "register_payload", "history": self.id}))["result"]["payload"]
                .as_u64()
                .unwrap();
        let prep = history_ok(json!({
            "op": "prepare_nav",
            "history": self.id,
            "direction": direction,
            "current": current
        }));
        let ticket = prep["result"]["ticket"].as_u64().unwrap();
        history_ok(json!({"op": "commit_nav", "history": self.id, "ticket": ticket}))["info"]
            .clone()
    }

    fn enter_uncertain(&self) -> Value {
        let current =
            history_ok(json!({"op": "register_payload", "history": self.id}))["result"]["payload"]
                .as_u64()
                .unwrap();
        let prep = history_ok(json!({
            "op": "prepare_nav",
            "history": self.id,
            "direction": "undo",
            "current": current
        }));
        let ticket = prep["result"]["ticket"].as_u64().unwrap();
        history_ok(json!({
            "op": "abort_nav",
            "history": self.id,
            "ticket": ticket,
            "unknown": true
        }))["info"]
            .clone()
    }

    fn clear(&self) -> Value {
        history_ok(json!({"op": "clear", "history": self.id}))["info"].clone()
    }
}

impl Drop for HistoryFixture {
    fn drop(&mut self) {
        let _ = history_call(json!({"op": "close", "history": self.id}));
    }
}

struct DecodedReceipt {
    token: u64,
    job_id: u64,
    job_kind: u32,
    phase: u32,
    outcome: u32,
    decision: u32,
    flags: u32,
    staged_document_id: [u8; 16],
    staged_history: u64,
    staged_top_serial: u64,
    staged_state_id: u64,
    staged_uncertain_generation: u64,
    completion_document_id: [u8; 16],
    completion_history: u64,
    saved_top_serial: u64,
    saved_state_id: u64,
    saved_uncertain_generation: u64,
    target_path: Vec<u8>,
}

/// Independent binary decoder using literal offsets from `narwhal_save_state_receipts.h`.
fn decode_receipt(bytes: &[u8]) -> DecodedReceipt {
    assert!(bytes.len() >= 152, "receipt too short: {}", bytes.len());
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    assert_eq!(u32_at(0), 1, "abi_version");
    let record_size = u32_at(4) as usize;
    assert_eq!(
        record_size,
        bytes.len(),
        "record_size must match total bytes"
    );
    assert_eq!(u32_at(44), 0, "reserved must be 0");
    let target_len = u64_at(144) as usize;
    assert_eq!(record_size, 152 + target_len, "prefix + target_len");
    DecodedReceipt {
        token: u64_at(8),
        job_id: u64_at(16),
        job_kind: u32_at(24),
        phase: u32_at(28),
        outcome: u32_at(32),
        decision: u32_at(36),
        flags: u32_at(40),
        staged_document_id: bytes[48..64].try_into().unwrap(),
        staged_history: u64_at(64),
        staged_top_serial: u64_at(72),
        staged_state_id: u64_at(80),
        staged_uncertain_generation: u64_at(88),
        completion_document_id: bytes[96..112].try_into().unwrap(),
        completion_history: u64_at(112),
        saved_top_serial: u64_at(120),
        saved_state_id: u64_at(128),
        saved_uncertain_generation: u64_at(136),
        target_path: bytes[152..152 + target_len].to_vec(),
    }
}

fn read_all_c(token: u64) -> Vec<u8> {
    // SAFETY: NULL/0 is the documented length query.
    let required = unsafe { narwhal_save_state_receipts_read_v1(token, null_mut(), 0) };
    assert!(required >= 152, "expected positive length, got {required}");
    let mut out = vec![0u8; required as usize];
    // SAFETY: output addresses `required` writable bytes.
    let got = unsafe { narwhal_save_state_receipts_read_v1(token, out.as_mut_ptr(), out.len()) };
    assert_eq!(got, required);
    out
}

fn capture_c(
    doc_id: [u8; 16],
    history: u64,
    job_id: u64,
    job_kind: u32,
    path: &[u8],
) -> (i32, u64) {
    assert_eq!(std::mem::size_of::<SaveStateCaptureV1>(), 64);
    let req = SaveStateCaptureV1 {
        abi_version: C_ABI_VERSION,
        record_size: 64,
        history,
        job_id,
        job_kind,
        reserved: 0,
        document_id: doc_id,
        target_path: path.as_ptr(),
        target_len: path.len() as u64,
    };
    let mut token = SENTINEL;
    // SAFETY: live local request, path slice, and token output.
    let status = unsafe { narwhal_save_state_receipts_capture_v1(&req, &mut token) };
    (status, token)
}

fn complete_c(token: u64, doc_id: [u8; 16], history: u64, outcome: u32) -> i32 {
    assert_eq!(std::mem::size_of::<SaveStateCompleteV1>(), 48);
    let req = SaveStateCompleteV1 {
        abi_version: C_ABI_VERSION,
        record_size: 48,
        token,
        current_history: history,
        outcome,
        reserved: 0,
        current_document_id: doc_id,
    };
    // SAFETY: live local request.
    unsafe { narwhal_save_state_receipts_complete_v1(&req) }
}

fn release_c(token: u64) {
    // SAFETY: caller owns token.
    assert_eq!(
        unsafe { narwhal_save_state_receipts_release_v1(token) },
        C_OK
    );
}

#[test]
fn stage_d_state10_edit11_complete_marks_10_modified_and_undo10_reads_unmodified() {
    assert_eq!(unsafe { narwhal_save_state_receipts_abi() }, 1);

    let doc_d = unique_doc_id(b'D');
    let hist_d = HistoryFixture::new();
    let info10 = hist_d.commit_edit("edit10");
    let serial10 = info10["top_serial"].as_u64().unwrap();
    let state10 = info10["state_id"].as_u64().unwrap();
    assert_eq!(serial10, 1);

    let path = b"/tmp/narwhal-stage-d-part.narwhal";
    let (status, token) = capture_c(doc_d, hist_d.id, 101, C_JOB_USER, path);
    assert_eq!(status, C_OK);
    assert_ne!(token, 0);
    assert_ne!(token, SENTINEL);

    // Pending receipt read reflects staged markers before completion.
    let pending = decode_receipt(&read_all_c(token));
    assert_eq!(pending.phase, C_PHASE_PENDING);
    assert_eq!(pending.outcome, C_OUTCOME_NONE);
    assert_eq!(pending.decision, C_DECISION_NONE);
    assert_eq!(pending.staged_document_id, doc_d);
    assert_eq!(pending.staged_history, hist_d.id);
    assert_eq!(pending.staged_top_serial, serial10);
    assert_eq!(pending.staged_state_id, state10);
    assert_eq!(pending.target_path, path);

    // Edit11 happens while the background save is in flight.
    let info11 = hist_d.commit_edit("edit11");
    let serial11 = info11["top_serial"].as_u64().unwrap();
    let state11 = info11["state_id"].as_u64().unwrap();
    assert_eq!(serial11, 2);
    assert_ne!(state11, state10);

    // Background worker finishes with success; complete consumes receipt once.
    assert_eq!(
        complete_c(token, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED),
        C_OK
    );
    let receipt_bytes = read_all_c(token);
    let done = decode_receipt(&receipt_bytes);
    assert_eq!(done.token, token);
    assert_eq!(done.job_id, 101);
    assert_eq!(done.job_kind, C_JOB_USER);
    assert_eq!(done.phase, C_PHASE_COMPLETED);
    assert_eq!(done.outcome, C_OUTCOME_SUCCEEDED);
    assert_eq!(done.decision, C_DECISION_STAGED_ONLY);
    assert_ne!(done.flags & C_FLAG_HAS_SAVED_MARKERS, 0);
    assert_ne!(done.flags & C_FLAG_SHOULD_MARK_SAVED, 0);
    assert_ne!(done.flags & C_FLAG_SHOULD_UPDATE_PATH, 0);
    assert_ne!(
        done.flags & C_FLAG_MODIFIED,
        0,
        "edited during save must stay modified"
    );
    assert_eq!(done.flags & C_FLAG_SAVED_UNCERTAIN, 0);
    assert_eq!(done.completion_document_id, doc_d);
    assert_eq!(done.completion_history, hist_d.id);
    assert_eq!(
        done.saved_top_serial, serial10,
        "saved top_serial must be staged10, not completion11"
    );
    assert_eq!(
        done.saved_state_id, state10,
        "saved state_id must be state10, not state11"
    );
    assert_eq!(done.saved_uncertain_generation, 0);
    assert_eq!(done.target_path, path);

    // Duplicate completion is refused and leaves receipt byte-identical.
    assert_eq!(
        complete_c(token, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED),
        C_DUPLICATE
    );
    assert_eq!(read_all_c(token), receipt_bytes);

    // Host checks doc_modified against emitted saved markers at state11 -> modified=true.
    let saved_markers = HistoryStateMarkers {
        top_serial: done.saved_top_serial,
        state_id: done.saved_state_id,
        uncertain_generation: None,
    };
    let live11 = hist_d.info();
    assert!(
        live11["state_id"].as_u64().unwrap() != saved_markers.state_id,
        "current state11 differs from saved marker10"
    );

    // Undo10 under existing history returns to exact state10 -> unmodified!
    let info_undo = hist_d.navigate("undo");
    assert_eq!(info_undo["top_serial"].as_u64().unwrap(), serial10);
    assert_eq!(info_undo["state_id"].as_u64().unwrap(), state10);
    assert!(!info_undo["uncertain"].as_bool().unwrap());
    assert!(!info_undo["captured"].as_bool().unwrap());
    assert_eq!(
        info_undo["state_id"].as_u64().unwrap(),
        saved_markers.state_id
    );

    // Redo11 -> modified again.
    let info_redo = hist_d.navigate("redo");
    assert_eq!(info_redo["state_id"].as_u64().unwrap(), state11);
    assert_ne!(
        info_redo["state_id"].as_u64().unwrap(),
        saved_markers.state_id
    );

    release_c(token);
}

#[test]
fn unchanged_user_save_emits_current_saved_and_unmodified() {
    let doc_d = unique_doc_id(b'C');
    let hist_d = HistoryFixture::new();
    let info10 = hist_d.commit_edit("box");
    let serial10 = info10["top_serial"].as_u64().unwrap();
    let state10 = info10["state_id"].as_u64().unwrap();

    let (status, token) = capture_c(doc_d, hist_d.id, 1, C_JOB_USER, b"C:/tmp/clean.narwhal");
    assert_eq!(status, C_OK);
    assert_eq!(
        complete_c(token, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED),
        C_OK
    );

    let done = decode_receipt(&read_all_c(token));
    assert_eq!(done.decision, C_DECISION_CURRENT_SAVED);
    assert_ne!(done.flags & C_FLAG_HAS_SAVED_MARKERS, 0);
    assert_ne!(done.flags & C_FLAG_SHOULD_MARK_SAVED, 0);
    assert_ne!(done.flags & C_FLAG_SHOULD_UPDATE_PATH, 0);
    assert_eq!(
        done.flags & C_FLAG_MODIFIED,
        0,
        "unchanged save must be unmodified"
    );
    assert_eq!(done.saved_top_serial, serial10);
    assert_eq!(done.saved_state_id, state10);

    // Uncommitted open command (`captured = true`) keeps modified=true even when state_id matches.
    let (status2, token2) = capture_c(doc_d, hist_d.id, 2, C_JOB_USER, b"C:/tmp/open.narwhal");
    assert_eq!(status2, C_OK);
    let payload =
        history_ok(json!({"op": "register_payload", "history": hist_d.id}))["result"]["payload"]
            .as_u64()
            .unwrap();
    history_ok(json!({"op": "begin", "history": hist_d.id, "name": "in_progress"}));
    history_ok(json!({"op": "capture", "history": hist_d.id, "payload": payload}));
    assert_eq!(
        complete_c(token2, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED),
        C_OK
    );
    let open_done = decode_receipt(&read_all_c(token2));
    assert_eq!(open_done.decision, C_DECISION_CURRENT_SAVED);
    assert_ne!(
        open_done.flags & C_FLAG_MODIFIED,
        0,
        "captured open edit is modified"
    );

    // Capturing while an open edit already has captured=true is refused with BUSY
    // so a staged receipt can never certify a pre-edit state_id after abandon.
    let (status3, token3) = capture_c(
        doc_d,
        hist_d.id,
        3,
        C_JOB_USER,
        b"C:/tmp/staged_open.narwhal",
    );
    assert_eq!(status3, C_BUSY);
    assert_eq!(token3, SENTINEL);
    history_ok(json!({"op": "abandon", "history": hist_d.id}));

    // Capture while Undo/Redo navigation is pending (PrepareNav..CommitNav) refuses BUSY.
    let cur_p =
        history_ok(json!({"op": "register_payload", "history": hist_d.id}))["result"]["payload"]
            .as_u64()
            .unwrap();
    let nav = history_ok(json!({
        "op": "prepare_nav",
        "history": hist_d.id,
        "direction": "undo",
        "current": cur_p
    }));
    let ticket = nav["result"]["ticket"].as_u64().unwrap();
    let (busy_status, busy_tok) = capture_c(doc_d, hist_d.id, 4, C_JOB_USER, b"C:/tmp/nav.narwhal");
    assert_eq!(busy_status, C_BUSY);
    assert_eq!(busy_tok, SENTINEL);
    history_ok(json!({
        "op": "abort_nav",
        "history": hist_d.id,
        "ticket": ticket,
        "unknown": false
    }));

    release_c(token);
    release_c(token2);
}

#[test]
fn document_switch_d_to_e_never_marks_e_and_history_mismatch_is_stale() {
    let doc_d = unique_doc_id(b'D');
    let doc_e = unique_doc_id(b'E');
    let hist_d = HistoryFixture::new();
    let hist_e = HistoryFixture::new();
    let _ = hist_d.commit_edit("d_edit");
    let info_e = hist_e.commit_edit("e_edit");
    let e_state = info_e["state_id"].as_u64().unwrap();

    // Case 1: D -> E switch (different document UUID and history).
    let (status, token) = capture_c(doc_d, hist_d.id, 10, C_JOB_USER, b"/tmp/d.narwhal");
    assert_eq!(status, C_OK);
    assert_eq!(
        complete_c(token, doc_e, hist_e.id, C_OUTCOME_SUCCEEDED),
        C_OK
    );

    let done = decode_receipt(&read_all_c(token));
    assert_eq!(done.decision, C_DECISION_STALE_DOCUMENT);
    assert_eq!(done.flags & C_FLAG_HAS_SAVED_MARKERS, 0);
    assert_eq!(done.flags & C_FLAG_SHOULD_MARK_SAVED, 0);
    assert_eq!(done.flags & C_FLAG_SHOULD_UPDATE_PATH, 0);
    assert_eq!(done.saved_top_serial, 0);
    assert_eq!(done.saved_state_id, 0);
    assert_eq!(done.completion_document_id, doc_e);
    assert_eq!(done.completion_history, hist_e.id);
    // E's history state was never touched.
    assert_eq!(hist_e.info()["state_id"].as_u64().unwrap(), e_state);
    release_c(token);

    // Case 2: Same UUID D, but history handle replaced (`hist_e` instead of `hist_d`).
    let (status2, token2) = capture_c(doc_d, hist_d.id, 11, C_JOB_USER, b"/tmp/d2.narwhal");
    assert_eq!(status2, C_OK);
    assert_eq!(
        complete_c(token2, doc_d, hist_e.id, C_OUTCOME_SUCCEEDED),
        C_OK
    );
    let done2 = decode_receipt(&read_all_c(token2));
    assert_eq!(done2.decision, C_DECISION_STALE_DOCUMENT);
    assert_eq!(done2.flags & C_FLAG_SHOULD_MARK_SAVED, 0);
    assert_eq!(done2.flags & C_FLAG_SHOULD_UPDATE_PATH, 0);
    release_c(token2);

    // Case 3: Staged for D/H_D, D -> E switch and H_E already retired -> still STALE_DOCUMENT.
    let (status3, token3) = capture_c(doc_d, hist_d.id, 12, C_JOB_USER, b"/tmp/d3.narwhal");
    assert_eq!(status3, C_OK);
    drop(hist_e);
    assert_eq!(
        complete_c(token3, doc_e, 999_999, C_OUTCOME_SUCCEEDED),
        C_OK
    );
    let done3 = decode_receipt(&read_all_c(token3));
    assert_eq!(done3.decision, C_DECISION_STALE_DOCUMENT);
    assert_eq!(done3.flags & C_FLAG_SHOULD_MARK_SAVED, 0);
    release_c(token3);
}

#[test]
fn failed_and_cancelled_completions_cannot_advance_and_refuse_duplicates() {
    let doc_d = unique_doc_id(b'F');
    let hist_d = HistoryFixture::new();
    let _ = hist_d.commit_edit("edit");

    for (outcome, want_decision) in [
        (C_OUTCOME_FAILED, C_DECISION_FAILED),
        (C_OUTCOME_CANCELLED, C_DECISION_CANCELLED),
    ] {
        let (status, token) = capture_c(doc_d, hist_d.id, 20, C_JOB_USER, b"/tmp/fail.narwhal");
        assert_eq!(status, C_OK);
        assert_eq!(complete_c(token, doc_d, hist_d.id, outcome), C_OK);

        let bytes = read_all_c(token);
        let done = decode_receipt(&bytes);
        assert_eq!(done.outcome, outcome);
        assert_eq!(done.decision, want_decision);
        assert_eq!(done.flags & C_FLAG_HAS_SAVED_MARKERS, 0);
        assert_eq!(done.flags & C_FLAG_SHOULD_MARK_SAVED, 0);
        assert_eq!(done.flags & C_FLAG_SHOULD_UPDATE_PATH, 0);
        assert_eq!(done.saved_top_serial, 0);
        assert_eq!(done.saved_state_id, 0);

        // Duplicate completion refused even with SUCCEEDED.
        assert_eq!(
            complete_c(token, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED),
            C_DUPLICATE
        );
        assert_eq!(read_all_c(token), bytes);
        release_c(token);
    }
}

#[test]
fn autosave_never_marks_saved_and_tracks_recovery_match() {
    let doc_d = unique_doc_id(b'A');
    let hist_d = HistoryFixture::new();
    let info10 = hist_d.commit_edit("edit10");
    let state10 = info10["state_id"].as_u64().unwrap();

    // Unchanged autosave: recovery matches, but never marks document saved or updates doc_path.
    let (s1, t1) = capture_c(doc_d, hist_d.id, 30, C_JOB_AUTOSAVE, b"/tmp/rec1.narwhal");
    assert_eq!(s1, C_OK);
    assert_eq!(complete_c(t1, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED), C_OK);
    let r1 = decode_receipt(&read_all_c(t1));
    assert_eq!(r1.job_kind, C_JOB_AUTOSAVE);
    assert_eq!(r1.decision, C_DECISION_CURRENT_SAVED);
    assert_eq!(r1.flags & C_FLAG_SHOULD_MARK_SAVED, 0);
    assert_eq!(r1.flags & C_FLAG_SHOULD_UPDATE_PATH, 0);
    assert_ne!(r1.flags & C_FLAG_MODIFIED, 0);
    assert_ne!(r1.flags & C_FLAG_AUTOSAVE_MATCHED_AT_COMPLETION, 0);
    assert_eq!(r1.saved_state_id, state10);
    // Live recovery check: matches at A, then becomes false once user commits B.
    let markers_a = HistoryStateMarkers {
        top_serial: r1.saved_top_serial,
        state_id: r1.saved_state_id,
        uncertain_generation: None,
    };
    assert!(autosave_covers_current(markers_a, false, markers_a));
    let info_b = hist_d.commit_edit("edit_after_autosave");
    let markers_b = HistoryStateMarkers {
        top_serial: info_b["top_serial"].as_u64().unwrap(),
        state_id: info_b["state_id"].as_u64().unwrap(),
        uncertain_generation: None,
    };
    assert!(!autosave_covers_current(markers_b, false, markers_a));
    release_c(t1);

    // Edited during autosave: recovery did not match at completion.
    let (s2, t2) = capture_c(doc_d, hist_d.id, 31, C_JOB_AUTOSAVE, b"/tmp/rec2.narwhal");
    assert_eq!(s2, C_OK);
    let _ = hist_d.commit_edit("edit11");
    assert_eq!(complete_c(t2, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED), C_OK);
    let r2 = decode_receipt(&read_all_c(t2));
    assert_eq!(r2.decision, C_DECISION_STAGED_ONLY);
    assert_eq!(r2.flags & C_FLAG_SHOULD_MARK_SAVED, 0);
    assert_eq!(r2.flags & C_FLAG_SHOULD_UPDATE_PATH, 0);
    assert_ne!(r2.flags & C_FLAG_MODIFIED, 0);
    assert_eq!(r2.flags & C_FLAG_AUTOSAVE_MATCHED_AT_COMPLETION, 0);
    release_c(t2);
}

#[test]
fn uncertain_generation_markers_survive_capture_and_clear() {
    let doc_d = unique_doc_id(b'U');
    let hist_d = HistoryFixture::new();
    let _ = hist_d.commit_edit("edit1");
    let uncertain_info = hist_d.enter_uncertain();
    assert!(uncertain_info["uncertain"].as_bool().unwrap());
    let gen_u = uncertain_info["generation"].as_u64().unwrap();
    let state_u = uncertain_info["state_id"].as_u64().unwrap();

    // 1. Staged while uncertain, completed while still at same uncertain generation -> CURRENT_SAVED.
    let (s1, t1) = capture_c(doc_d, hist_d.id, 40, C_JOB_USER, b"/tmp/u1.narwhal");
    assert_eq!(s1, C_OK);
    assert_eq!(complete_c(t1, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED), C_OK);
    let r1 = decode_receipt(&read_all_c(t1));
    assert_eq!(r1.decision, C_DECISION_CURRENT_SAVED);
    assert_ne!(r1.flags & C_FLAG_STAGED_UNCERTAIN, 0);
    assert_ne!(r1.flags & C_FLAG_SAVED_UNCERTAIN, 0);
    assert_eq!(r1.staged_uncertain_generation, gen_u);
    assert_eq!(r1.saved_uncertain_generation, gen_u);
    assert_eq!(r1.saved_state_id, state_u);
    assert_eq!(r1.flags & C_FLAG_MODIFIED, 0);
    release_c(t1);

    // 2. Staged while uncertain, history cleared before completion -> STAGED_ONLY, modified=true.
    let (s2, t2) = capture_c(doc_d, hist_d.id, 41, C_JOB_USER, b"/tmp/u2.narwhal");
    assert_eq!(s2, C_OK);
    let cleared = hist_d.clear();
    assert!(!cleared["uncertain"].as_bool().unwrap());
    assert_eq!(complete_c(t2, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED), C_OK);
    let r2 = decode_receipt(&read_all_c(t2));
    assert_eq!(r2.decision, C_DECISION_STAGED_ONLY);
    assert_ne!(r2.flags & C_FLAG_SAVED_UNCERTAIN, 0);
    assert_eq!(r2.saved_uncertain_generation, gen_u);
    assert_ne!(r2.flags & C_FLAG_MODIFIED, 0);
    release_c(t2);

    // 3. Staged while certain, becomes uncertain before completion -> STAGED_ONLY, saved_uncertain=false.
    let info_c = hist_d.commit_edit("after_clear");
    let state_c = info_c["state_id"].as_u64().unwrap();
    let (s3, t3) = capture_c(doc_d, hist_d.id, 42, C_JOB_USER, b"/tmp/u3.narwhal");
    assert_eq!(s3, C_OK);
    let _ = hist_d.enter_uncertain();
    assert_eq!(complete_c(t3, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED), C_OK);
    let r3 = decode_receipt(&read_all_c(t3));
    assert_eq!(r3.decision, C_DECISION_STAGED_ONLY);
    assert_eq!(r3.flags & C_FLAG_STAGED_UNCERTAIN, 0);
    assert_eq!(r3.flags & C_FLAG_SAVED_UNCERTAIN, 0);
    assert_eq!(r3.saved_uncertain_generation, 0);
    assert_eq!(r3.saved_state_id, state_c);
    assert_ne!(r3.flags & C_FLAG_MODIFIED, 0);
    release_c(t3);
}

#[test]
fn close_and_drain_enforces_busy_cancels_pending_and_rejects_new_captures() {
    let doc_d = unique_doc_id(b'L');
    let hist_d = HistoryFixture::new();
    let _ = hist_d.commit_edit("item");

    let (s1, t1) = capture_c(doc_d, hist_d.id, 50, C_JOB_USER, b"/tmp/drain1.narwhal");
    assert_eq!(s1, C_OK);
    assert_eq!(complete_c(t1, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED), C_OK);

    let (s2, t2) = capture_c(doc_d, hist_d.id, 51, C_JOB_USER, b"/tmp/drain2.narwhal");
    assert_eq!(s2, C_OK);

    // Closing while receipts are held returns BUSY without freeing either token.
    // SAFETY: 16-byte live UUID.
    assert_eq!(
        unsafe { narwhal_save_state_receipts_close_v1(doc_d.as_ptr()) },
        C_BUSY
    );

    // New captures for the closing document are rejected with CLOSED and leave sentinel untouched.
    let (s3, t3) = capture_c(doc_d, hist_d.id, 52, C_JOB_USER, b"/tmp/drain3.narwhal");
    assert_eq!(s3, C_CLOSED);
    assert_eq!(t3, SENTINEL);

    // Completing the cancelled pending receipt t2 cannot advance saved markers even if
    // worker succeeded and even after the document's history handle is closed.
    let hist_d_id = hist_d.id;
    drop(hist_d);
    assert_eq!(complete_c(t2, doc_d, hist_d_id, C_OUTCOME_SUCCEEDED), C_OK);
    let r2 = decode_receipt(&read_all_c(t2));
    assert_eq!(r2.outcome, C_OUTCOME_CANCELLED);
    assert_eq!(r2.decision, C_DECISION_CANCELLED);
    assert_ne!(r2.flags & C_FLAG_CANCELLED_BY_CLOSE, 0);
    assert_eq!(r2.flags & C_FLAG_HAS_SAVED_MARKERS, 0);
    assert_eq!(r2.flags & C_FLAG_SHOULD_MARK_SAVED, 0);
    assert_eq!(r2.flags & C_FLAG_SHOULD_UPDATE_PATH, 0);

    // BUSY remains until every live lease is released.
    release_c(t1);
    assert_eq!(
        unsafe { narwhal_save_state_receipts_close_v1(doc_d.as_ptr()) },
        C_BUSY
    );
    release_c(t2);
    assert_eq!(
        unsafe { narwhal_save_state_receipts_close_v1(doc_d.as_ptr()) },
        C_OK
    );

    // Idempotent close and continued capture rejection after drained close.
    assert_eq!(
        unsafe { narwhal_save_state_receipts_close_v1(doc_d.as_ptr()) },
        C_OK
    );
    let (s4, t4) = capture_c(doc_d, hist_d_id, 53, C_JOB_USER, b"/tmp/drain4.narwhal");
    assert_eq!(s4, C_CLOSED);
    assert_eq!(t4, SENTINEL);
}

#[repr(align(8))]
struct Aligned64([u8; 96]);

#[test]
fn capacity_no_write_and_malformed_abi_inputs_are_refused_without_side_effects() {
    let doc_d = unique_doc_id(b'M');
    let hist_d = HistoryFixture::new();
    let _ = hist_d.commit_edit("m1");
    let path = b"/tmp/capacity.narwhal";

    let (status, token) = capture_c(doc_d, hist_d.id, 60, C_JOB_USER, path);
    assert_eq!(status, C_OK);
    let required = read_all_c(token).len();
    assert_eq!(required, 152 + path.len());

    // Insufficient capacity leaves output byte-for-byte untouched.
    let mut short = vec![0xA5u8; required - 1];
    let got =
        unsafe { narwhal_save_state_receipts_read_v1(token, short.as_mut_ptr(), short.len()) };
    assert_eq!(got as usize, required);
    assert!(short.iter().all(|b| *b == 0xA5), "short read wrote bytes");

    // Null output with nonzero capacity refused.
    assert_eq!(
        unsafe { narwhal_save_state_receipts_read_v1(token, null_mut(), 8) },
        -(C_INVALID as i64)
    );

    // Absent / zero / released tokens.
    assert_eq!(
        unsafe { narwhal_save_state_receipts_read_v1(0, null_mut(), 0) },
        -(C_ABSENT as i64)
    );
    assert_eq!(
        unsafe { narwhal_save_state_receipts_read_v1(u64::MAX, null_mut(), 0) },
        -(C_ABSENT as i64)
    );
    assert_eq!(
        unsafe { narwhal_save_state_receipts_release_v1(0) },
        C_ABSENT
    );
    release_c(token);
    assert_eq!(
        unsafe { narwhal_save_state_receipts_release_v1(token) },
        C_ABSENT
    );
    assert_eq!(
        unsafe { narwhal_save_state_receipts_read_v1(token, null_mut(), 0) },
        -(C_ABSENT as i64)
    );
    assert_eq!(
        complete_c(token, doc_d, hist_d.id, C_OUTCOME_SUCCEEDED),
        C_ABSENT
    );

    // Malformed capture ABI inputs never write *token.
    let valid_req = SaveStateCaptureV1 {
        abi_version: C_ABI_VERSION,
        record_size: 64,
        history: hist_d.id,
        job_id: 61,
        job_kind: C_JOB_USER,
        reserved: 0,
        document_id: doc_d,
        target_path: path.as_ptr(),
        target_len: path.len() as u64,
    };

    // Null pointers.
    let mut tok = SENTINEL;
    assert_eq!(
        unsafe { narwhal_save_state_receipts_capture_v1(null(), &mut tok) },
        C_INVALID
    );
    assert_eq!(tok, SENTINEL);
    assert_eq!(
        unsafe { narwhal_save_state_receipts_capture_v1(&valid_req, null_mut()) },
        C_INVALID
    );

    // Misaligned request and misaligned token output.
    let mut unaligned = Aligned64([0u8; 96]);
    unsafe {
        std::ptr::write_unaligned(
            unaligned.0.as_mut_ptr().add(1).cast::<SaveStateCaptureV1>(),
            valid_req,
        );
    }
    assert_eq!(
        unsafe {
            narwhal_save_state_receipts_capture_v1(
                unaligned.0.as_ptr().add(1).cast::<SaveStateCaptureV1>(),
                &mut tok,
            )
        },
        C_INVALID
    );
    assert_eq!(tok, SENTINEL);

    let mut out_buf = Aligned64([0u8; 96]);
    unsafe {
        std::ptr::copy_nonoverlapping(
            SENTINEL.to_le_bytes().as_ptr(),
            out_buf.0.as_mut_ptr().add(1),
            8,
        );
    }
    assert_eq!(
        unsafe {
            narwhal_save_state_receipts_capture_v1(
                &valid_req,
                out_buf.0.as_mut_ptr().add(1).cast::<u64>(),
            )
        },
        C_INVALID
    );
    assert_eq!(
        unsafe { std::ptr::read_unaligned(out_buf.0.as_ptr().add(1).cast::<u64>()) },
        SENTINEL
    );

    // Aliasing: token overlaps request or target_path.
    let mut aliased_req = valid_req;
    let aliased_tok = (&mut aliased_req as *mut SaveStateCaptureV1).cast::<u64>();
    assert_eq!(
        unsafe { narwhal_save_state_receipts_capture_v1(&aliased_req, aliased_tok) },
        C_INVALID
    );
    assert_eq!(aliased_req.abi_version, C_ABI_VERSION);

    let mut path_storage = [b'a'; 16];
    let aliased_path_req = SaveStateCaptureV1 {
        target_path: path_storage.as_ptr(),
        target_len: 16,
        ..valid_req
    };
    let path_tok = path_storage.as_mut_ptr().cast::<u64>();
    assert_eq!(
        unsafe { narwhal_save_state_receipts_capture_v1(&aliased_path_req, path_tok) },
        C_INVALID
    );
    assert_eq!(path_storage, [b'a'; 16]);

    // Invalid versions, sizes, reserved, nil UUID, invalid UTF-8, NUL byte, bad spans, unknown history.
    let bad_utf8 = [0xFFu8, 0xFE];
    let nul_path = b"/tmp/a\0b";
    let huge_path = vec![b'x'; 8193];
    let bad_cases: Vec<(i32, SaveStateCaptureV1)> = vec![
        (
            C_INVALID,
            SaveStateCaptureV1 {
                abi_version: 2,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                record_size: 63,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                reserved: 1,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                document_id: [0u8; 16],
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                history: 0,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                job_id: 0,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                job_kind: 99,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                target_len: 0,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                target_path: null(),
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                target_path: bad_utf8.as_ptr(),
                target_len: bad_utf8.len() as u64,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                target_path: nul_path.as_ptr(),
                target_len: nul_path.len() as u64,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                target_path: huge_path.as_ptr(),
                target_len: huge_path.len() as u64,
                ..valid_req
            },
        ),
        (
            C_INVALID,
            SaveStateCaptureV1 {
                target_path: usize::MAX as *const u8,
                target_len: 16,
                ..valid_req
            },
        ),
        (
            C_HISTORY_UNKNOWN,
            SaveStateCaptureV1 {
                history: u64::MAX,
                ..valid_req
            },
        ),
    ];
    for (want, bad) in bad_cases {
        let mut t = SENTINEL;
        assert_eq!(
            unsafe { narwhal_save_state_receipts_capture_v1(&bad, &mut t) },
            want
        );
        assert_eq!(t, SENTINEL);
    }

    // Malformed complete and close calls.
    assert_eq!(
        unsafe { narwhal_save_state_receipts_complete_v1(null()) },
        C_INVALID
    );
    assert_eq!(
        unsafe { narwhal_save_state_receipts_close_v1(null()) },
        C_INVALID
    );
    let nil = [0u8; 16];
    assert_eq!(
        unsafe { narwhal_save_state_receipts_close_v1(nil.as_ptr()) },
        C_INVALID
    );
    let bad_complete = SaveStateCompleteV1 {
        abi_version: 9,
        record_size: 48,
        token: 1,
        current_history: hist_d.id,
        outcome: C_OUTCOME_SUCCEEDED,
        reserved: 0,
        current_document_id: doc_d,
    };
    assert_eq!(
        unsafe { narwhal_save_state_receipts_complete_v1(&bad_complete) },
        C_INVALID
    );
}

#[test]
fn safe_rust_wrapper_and_concurrent_receipts_preserve_isolation() {
    let mut handles = Vec::new();
    for worker in 0..4u8 {
        handles.push(thread::spawn(move || {
            let doc = unique_doc_id(b'W' + worker);
            let hist = HistoryFixture::new();
            let info1 = hist.commit_edit("w1");
            let state1 = info1["state_id"].as_u64().unwrap();
            let tok = capture_receipt(
                doc,
                hist.id,
                100 + worker as u64,
                C_JOB_USER,
                "/tmp/w.narwhal",
            )
            .unwrap();
            let _ = hist.commit_edit("w2");
            complete_receipt(tok, doc, hist.id, C_OUTCOME_SUCCEEDED).unwrap();
            let bytes = read_receipt_bytes(tok).unwrap();
            let decoded = decode_receipt(&bytes);
            assert_eq!(decoded.decision, C_DECISION_STAGED_ONLY);
            assert_eq!(decoded.saved_state_id, state1);

            let live_after_undo = hist.navigate("undo");
            let current = HistoryStateMarkers {
                top_serial: live_after_undo["top_serial"].as_u64().unwrap(),
                state_id: live_after_undo["state_id"].as_u64().unwrap(),
                uncertain_generation: if live_after_undo["uncertain"].as_bool().unwrap() {
                    Some(live_after_undo["generation"].as_u64().unwrap())
                } else {
                    None
                },
            };
            let current_captured = live_after_undo["captured"].as_bool().unwrap();
            let saved = HistoryStateMarkers {
                top_serial: decoded.saved_top_serial,
                state_id: decoded.saved_state_id,
                uncertain_generation: None,
            };
            assert!(!is_history_modified(current, current_captured, saved));

            assert_eq!(close_document(doc), Err(C_BUSY));
            release_receipt(tok).unwrap();
            assert_eq!(close_document(doc), Ok(()));
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}
