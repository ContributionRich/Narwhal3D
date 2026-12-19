//! SPDX-License-Identifier: GPL-3.0-or-later
//! Independent-literal integration tests for Issue #650:
//! Crash-safe, versioned append/checkpoint local conversation notebook without
//! restoring execution authority.

use narwhal_automation::{
    conversation::{Binding, Config, Conversation, Token},
    conversation_journal::{
        EntryRole, JournalEventInput, JournalStore, MAX_NOTEBOOKS, MAX_RECORDS_PER_NOTEBOOK,
        MAX_TEXT_BYTES, TurnState,
    },
    modeling::{Context as ModelingContext, Mode, Ticket},
    narwhal_conversation_journal_abi, narwhal_conversation_journal_json,
    narwhal_workflow_api_revision, narwhal_workflow_json,
    provider::Provider,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const OUTPUT_CAPACITY: usize = 524_288;
const DOC_A: &str = "0000000000000000000000000000000a";
const UUID_VASE: &str = "11111111-2222-3333-4444-555555555501";

static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(tag: &str) -> Self {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "narwhal-journal-test-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test root");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn event(seq: u64, role: EntryRole, text: &str) -> JournalEventInput {
    JournalEventInput {
        seq,
        role,
        text: text.to_owned(),
        turn_state: None,
        provenance: None,
    }
}

fn journal_rpc(payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).expect("encode rpc");
    let mut output = vec![0u8; OUTPUT_CAPACITY];
    let size = unsafe {
        narwhal_conversation_journal_json(
            raw.as_ptr(),
            raw.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(size > 0 && (size as usize) <= OUTPUT_CAPACITY);
    serde_json::from_slice(&output[..size as usize]).expect("decode rpc")
}

fn workflow_rpc(handle: u64, payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).expect("encode workflow rpc");
    let mut output = vec![0u8; OUTPUT_CAPACITY];
    let size = unsafe {
        narwhal_workflow_json(
            handle,
            raw.as_ptr(),
            raw.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(size > 0 && (size as usize) <= OUTPUT_CAPACITY);
    serde_json::from_slice(&output[..size as usize]).expect("decode workflow rpc")
}

fn binding(doc: &str, provider: Provider) -> Binding {
    Binding {
        config: Config {
            provider_id: provider,
            model: "fixture-journal".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_SECRET_ENV".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn modeling_ctx(doc: &str, fp_char: char, undo_serial: u64) -> ModelingContext {
    ModelingContext {
        document_session: doc.into(),
        fingerprint: fp_char.to_string().repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: undo_serial,
    }
}

#[test]
fn literal_append_restart_reopen_yields_exact_order_review_and_zero_pending() {
    let root = TempRoot::new("literal-order");
    {
        let store = JournalStore::new(root.path()).expect("init store");
        store
            .append(
                "vase-session",
                event(1, EntryRole::User, "make a tapered vase"),
            )
            .expect("append 1");
        store
            .append("vase-session", event(2, EntryRole::Status, "batch applied"))
            .expect("append 2");
        store
            .append(
                "vase-session",
                event(3, EntryRole::Assistant, "inspect the rim"),
            )
            .expect("append 3");
    }

    // Simulated restart: fresh JournalStore over the same private root.
    let reopened_store = JournalStore::new(root.path()).expect("reopen store");
    let opened = reopened_store.open("vase-session").expect("open notebook");

    assert_eq!(opened.entries.len(), 3);
    assert_eq!(opened.entries[0].seq, 1);
    assert_eq!(opened.entries[0].role, EntryRole::User);
    assert_eq!(opened.entries[0].text, "make a tapered vase");
    assert_eq!(opened.entries[1].seq, 2);
    assert_eq!(opened.entries[1].role, EntryRole::Status);
    assert_eq!(opened.entries[1].text, "batch applied");
    assert_eq!(opened.entries[2].seq, 3);
    assert_eq!(opened.entries[2].role, EntryRole::Assistant);
    assert_eq!(opened.entries[2].text, "inspect the rim");

    assert_eq!(opened.pending_count, 0);
    assert_eq!(opened.mode, Mode::Review);
    assert_eq!(serde_json::to_value(opened.mode).unwrap(), json!("review"));
    assert_eq!(opened.turn_state, TurnState::Completed);
    assert!(!opened.interrupted_tail);
    assert!(opened.display_only);
    assert!(!opened.authority_carried);
    assert_eq!(opened.tickets_carried, 0);
    assert_eq!(opened.permits_carried, 0);
    assert!(!opened.build_authority_carried);
}

#[test]
fn truncated_tail_mid_utf8_recovers_two_complete_records_and_reports_interrupted_tail() {
    let root = TempRoot::new("mid-utf8-tail");
    let store = JournalStore::new(root.path()).expect("init store");
    store
        .append(
            "vase-utf8",
            event(1, EntryRole::User, "make a tapered vase"),
        )
        .expect("append 1");
    store
        .append("vase-utf8", event(2, EntryRole::Status, "batch applied"))
        .expect("append 2");
    store
        .append(
            "vase-utf8",
            event(3, EntryRole::Assistant, "inspect the rim 🏺"),
        )
        .expect("append 3");

    // Truncate inside the 4-byte UTF-8 sequence for '🏺' in the third record.
    let journal_path = root.path().join("vase-utf8.journal");
    let bytes = fs::read(&journal_path).expect("read journal bytes");
    let marker = "🏺".as_bytes();
    let pos = bytes
        .windows(marker.len())
        .position(|w| w == marker)
        .expect("locate multi-byte UTF-8 marker");
    let cut_bytes = &bytes[..pos + 2];
    assert!(
        std::str::from_utf8(cut_bytes).is_err(),
        "cut must be mid-UTF8"
    );
    fs::write(&journal_path, cut_bytes).expect("write truncated journal");

    let recovered = store.open("vase-utf8").expect("recover partial notebook");
    assert!(recovered.interrupted_tail);
    assert!(recovered.truncated_tail_bytes > 0);
    assert_eq!(recovered.turn_state, TurnState::Interrupted);
    assert_eq!(recovered.pending_count, 0);
    assert_eq!(recovered.mode, Mode::Review);
    assert_eq!(recovered.entries.len(), 2);
    assert_eq!(recovered.entries[0].role, EntryRole::User);
    assert_eq!(recovered.entries[0].text, "make a tapered vase");
    assert_eq!(recovered.entries[1].role, EntryRole::Status);
    assert_eq!(recovered.entries[1].text, "batch applied");

    // Appending seq 3 after interrupted tail atomically repairs the tail and persists cleanly.
    let repaired = store
        .append(
            "vase-utf8",
            event(3, EntryRole::Assistant, "inspect the rim"),
        )
        .expect("append after tail repair");
    assert!(!repaired.interrupted_tail);
    assert_eq!(repaired.entries.len(), 3);
    assert_eq!(repaired.entries[2].text, "inspect the rim");

    let reopened = store.open("vase-utf8").expect("reopen repaired notebook");
    assert!(!reopened.interrupted_tail);
    assert_eq!(reopened.entries.len(), 3);
    assert_eq!(reopened.entries[2].text, "inspect the rim");
}

#[test]
fn single_byte_corruption_inside_complete_record_is_refused_via_checksum() {
    let root = TempRoot::new("single-byte-corrupt");
    let store = JournalStore::new(root.path()).expect("init store");
    store
        .append(
            "vase-corrupt",
            event(1, EntryRole::User, "make a tapered vase"),
        )
        .expect("append 1");
    store
        .append("vase-corrupt", event(2, EntryRole::Status, "batch applied"))
        .expect("append 2");
    store
        .append(
            "vase-corrupt",
            event(3, EntryRole::Assistant, "inspect the rim"),
        )
        .expect("append 3");

    let journal_path = root.path().join("vase-corrupt.journal");
    let mut bytes = fs::read(&journal_path).expect("read journal");
    let target = b"batch applied";
    let pos = bytes
        .windows(target.len())
        .position(|w| w == target)
        .expect("locate status record text");
    // Flip a single byte inside the complete status record.
    bytes[pos] = b'B';
    fs::write(&journal_path, &bytes).expect("write single-byte corrupted journal");

    assert_eq!(
        store.open("vase-corrupt").unwrap_err(),
        "journal_checksum_mismatch"
    );

    // Listing keeps running without crashing and marks the corrupted notebook explicitly.
    let listing = store.list().expect("list notebooks");
    assert_eq!(listing.len(), 1);
    assert!(listing[0].corrupted);
    assert_eq!(
        listing[0].error.as_deref(),
        Some("journal_checksum_mismatch")
    );
}

#[test]
fn checkpoint_corruption_and_non_final_broken_line_are_refused() {
    let root = TempRoot::new("checkpoint-corrupt");
    let store = JournalStore::new(root.path()).expect("init store");
    store
        .append(
            "vase-ckpt",
            event(1, EntryRole::User, "make a tapered vase"),
        )
        .expect("append 1");
    store
        .append("vase-ckpt", event(2, EntryRole::Status, "batch applied"))
        .expect("append 2");
    store.checkpoint("vase-ckpt").expect("checkpoint");

    let journal_path = root.path().join("vase-ckpt.journal");
    let mut bytes = fs::read(&journal_path).expect("read checkpoint");
    let target = b"batch applied";
    let pos = bytes
        .windows(target.len())
        .position(|w| w == target)
        .expect("locate status text in checkpoint");
    bytes[pos] = b'X';
    fs::write(&journal_path, &bytes).expect("write corrupted checkpoint");

    assert_eq!(
        store.open("vase-ckpt").unwrap_err(),
        "journal_checksum_mismatch"
    );

    // Invalid UTF-8 on a complete line (terminated by '\n') must fail cleanly, not look like interrupted_tail.
    store
        .append("bad-line", event(1, EntryRole::User, "first"))
        .expect("append 1");
    store
        .append("bad-line", event(2, EntryRole::Status, "second"))
        .expect("append 2");
    let bad_path = root.path().join("bad-line.journal");
    let mut bad_bytes = fs::read(&bad_path).expect("read bad-line");
    let needle = b"first";
    let npos = bad_bytes
        .windows(needle.len())
        .position(|w| w == needle)
        .expect("find first");
    bad_bytes[npos] = 0xFF;
    fs::write(&bad_path, &bad_bytes).expect("write invalid utf8 line");
    assert_eq!(store.open("bad-line").unwrap_err(), "journal_corrupted");
}

#[test]
fn pending_and_cancelled_turns_reload_as_interrupted_without_authority() {
    let root = TempRoot::new("interrupted-turns");
    let store = JournalStore::new(root.path()).expect("init store");

    // Pending turn (no assistant completion).
    store
        .append(
            "pending-nb",
            JournalEventInput {
                seq: 1,
                role: EntryRole::User,
                text: "make a tapered vase".into(),
                turn_state: Some(TurnState::Pending),
                provenance: None,
            },
        )
        .expect("append pending");
    let reopened_pending = store.open("pending-nb").expect("open pending");
    assert_eq!(reopened_pending.turn_state, TurnState::Interrupted);
    assert_eq!(reopened_pending.pending_count, 0);
    assert_eq!(reopened_pending.mode, Mode::Review);
    assert!(!reopened_pending.authority_carried);
    assert_eq!(reopened_pending.tickets_carried, 0);
    assert_eq!(reopened_pending.permits_carried, 0);
    assert!(!reopened_pending.build_authority_carried);

    // Live Conversation in Build mode with an in-flight turn that gets cancelled.
    let mut conv =
        Conversation::new(1, binding(DOC_A, Provider::OpenaiResponses)).expect("new conversation");
    conv.modeling_mode(Mode::Build).expect("enable build mode");

    let ready = conv
        .begin(
            binding(DOC_A, Provider::OpenaiResponses),
            Some("make a tapered vase".into()),
            Value::Null,
            30_000,
            2048,
        )
        .expect("begin turn");
    let token: Token = serde_json::from_value(ready["token"].clone()).expect("token");

    // Provider responds with opaque encrypted reasoning + a modeling tool call.
    let raw_reply = serde_json::to_string(&json!({
        "id": "resp-1",
        "object": "response",
        "status": "completed",
        "output": [
            {
                "id": "rs-1",
                "type": "reasoning",
                "status": "completed",
                "encrypted_content": "TOP_SECRET_OPAQUE_REASONING_BLOB",
                "summary": []
            },
            {
                "id": "fc-1",
                "type": "function_call",
                "status": "completed",
                "call_id": "call_vase_1",
                "name": "narwhal_model",
                "arguments": serde_json::to_string(&json!({
                    "label": "vase",
                    "steps": [{
                        "id": "vase_body",
                        "name": "Vase",
                        "publish": true,
                        "replace": null,
                        "action": {"op": "box", "origin": [0, 0, 0], "size": [4, 8, 12]}
                    }]
                })).unwrap()
            }
        ],
        "usage": {"output_tokens": 15}
    }))
    .expect("serialize responses reply");
    let complete = conv.complete(
        token.clone(),
        binding(DOC_A, Provider::OpenaiResponses),
        Some(raw_reply),
        None,
    );
    assert_eq!(complete["status"], "tool_calls");

    // Stage and consume modeling in Build mode, commit publication, then cancel mid-turn.
    let ctx = modeling_ctx(DOC_A, 'a', 0);
    let staged = conv
        .stage_modeling(
            token.clone(),
            binding(DOC_A, Provider::OpenaiResponses),
            "call_vase_1".into(),
            ctx.clone(),
        )
        .expect("stage modeling");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).expect("ticket");
    conv.consume_modeling(
        ticket.clone(),
        binding(DOC_A, Provider::OpenaiResponses),
        ctx,
    )
    .expect("consume modeling");
    conv.modeling_publication(
        ticket,
        binding(DOC_A, Provider::OpenaiResponses),
        json!({
            "applied": true,
            "undo_serial": 1,
            "objects": [{
                "step": "vase_body",
                "object_id": UUID_VASE,
                "valid": true,
                "solid": true,
                "airtight": true,
                "volume": 384.0,
                "bounds": [[0, 0, 0], [4, 8, 12]]
            }]
        }),
        false,
    )
    .expect("record publication");

    // Now cancel the active conversation before the assistant finishes.
    let cancel_out = conv.cancel();
    assert_eq!(cancel_out["status"], "cancelled");

    conv.flush_journal_events(&store, "cancelled-nb")
        .expect("flush journal");

    let reopened = store.open("cancelled-nb").expect("reopen cancelled");
    assert_eq!(reopened.turn_state, TurnState::Interrupted);
    assert_eq!(reopened.pending_count, 0);
    assert_eq!(reopened.mode, Mode::Review);
    assert!(!reopened.authority_carried);
    assert_eq!(reopened.tickets_carried, 0);
    assert_eq!(reopened.permits_carried, 0);
    assert!(!reopened.build_authority_carried);
    assert!(
        reopened
            .entries
            .iter()
            .any(|e| e.text == "make a tapered vase")
    );
    assert!(reopened.entries.iter().any(|e| e.text == "batch applied"));
    assert!(reopened.entries.iter().any(|e| e.text == "turn cancelled"));

    let prov = reopened.provenance.as_ref().expect("sanitized provenance");
    assert_eq!(prov.committed_objects.len(), 1);
    assert_eq!(prov.committed_objects[0].object_id, UUID_VASE);
    assert_eq!(prov.receipts.len(), 1);
    assert!(prov.receipts[0].confirmed);

    // Ensure disk file NEVER contains opaque reasoning, credentials, tickets, permits, or build authority.
    let raw_disk = fs::read_to_string(root.path().join("cancelled-nb.journal")).expect("read disk");
    for forbidden_substr in [
        "TOP_SECRET_OPAQUE_REASONING_BLOB",
        "NARWHAL_TEST_SECRET_ENV",
        "\"ticket\"",
        "\"decision_token\"",
        "\"visual_permits\"",
        "\"build_authority\"",
        "\"modeling_mode\"",
        "\"endpoint\"",
    ] {
        assert!(
            !raw_disk.contains(forbidden_substr),
            "notebook leaked forbidden content: {forbidden_substr}"
        );
    }
}

#[test]
fn duplicate_sequence_three_and_sequence_gaps_are_refused_cleanly() {
    let root = TempRoot::new("seq-check");
    let store = JournalStore::new(root.path()).expect("init store");
    store
        .append("vase-seq", event(1, EntryRole::User, "make a tapered vase"))
        .expect("append 1");
    store
        .append("vase-seq", event(2, EntryRole::Status, "batch applied"))
        .expect("append 2");
    store
        .append(
            "vase-seq",
            event(3, EntryRole::Assistant, "inspect the rim"),
        )
        .expect("append 3");

    // Duplicate sequence 3 must be refused cleanly.
    assert_eq!(
        store
            .append(
                "vase-seq",
                event(3, EntryRole::Assistant, "duplicate three")
            )
            .unwrap_err(),
        "journal_duplicate_sequence"
    );
    // Earlier duplicate sequence 1 must also be refused.
    assert_eq!(
        store
            .append("vase-seq", event(1, EntryRole::User, "duplicate one"))
            .unwrap_err(),
        "journal_duplicate_sequence"
    );
    // Sequence 0 and sequence gap 5 must be refused.
    assert_eq!(
        store
            .append("vase-seq", event(0, EntryRole::Status, "zero"))
            .unwrap_err(),
        "journal_invalid_sequence"
    );
    assert_eq!(
        store
            .append("vase-seq", event(5, EntryRole::Status, "gap"))
            .unwrap_err(),
        "journal_sequence_gap"
    );

    let opened = store.open("vase-seq").expect("open after refused appends");
    assert_eq!(opened.entries.len(), 3);
    assert_eq!(opened.last_seq, 3);
    assert_eq!(opened.entries[2].text, "inspect the rim");
}

#[test]
fn failed_checkpoint_leaves_previous_notebook_readable_and_valid_checkpoint_compacts() {
    let root = TempRoot::new("checkpoint-atomic");
    let store = JournalStore::new(root.path()).expect("init store");
    store
        .append(
            "vase-atomic",
            event(1, EntryRole::User, "make a tapered vase"),
        )
        .expect("append 1");
    store
        .append("vase-atomic", event(2, EntryRole::Status, "batch applied"))
        .expect("append 2");
    store
        .append(
            "vase-atomic",
            event(3, EntryRole::Assistant, "inspect the rim"),
        )
        .expect("append 3");

    // Simulate a failure right before atomic rename.
    let failed = store.checkpoint_with_before_rename("vase-atomic", |tmp_path| {
        assert!(tmp_path.exists(), "temp file was flushed before rename");
        Err("journal_checkpoint_io_failed")
    });
    assert_eq!(failed.unwrap_err(), "journal_checkpoint_io_failed");

    // Temporary file must have been cleaned up and previous notebook must still be readable.
    for entry in fs::read_dir(root.path()).expect("read root") {
        let name = entry.unwrap().file_name();
        let name_str = name.to_string_lossy();
        assert!(
            !name_str.starts_with(".tmp-"),
            "leftover temp file after failed checkpoint: {name_str}"
        );
    }
    let still_intact = store
        .open("vase-atomic")
        .expect("previous notebook readable");
    assert_eq!(still_intact.entries.len(), 3);
    assert_eq!(still_intact.entries[0].text, "make a tapered vase");
    assert_eq!(still_intact.entries[1].text, "batch applied");
    assert_eq!(still_intact.entries[2].text, "inspect the rim");

    // Now run a real checkpoint and append seq 4 afterward.
    let checkpointed = store
        .checkpoint("vase-atomic")
        .expect("checkpoint succeeds");
    assert_eq!(checkpointed.entries.len(), 3);
    assert_eq!(checkpointed.last_seq, 3);

    let after_ckpt = store
        .append(
            "vase-atomic",
            event(4, EntryRole::User, "flare the rim 2 mm"),
        )
        .expect("append 4 after checkpoint");
    assert_eq!(after_ckpt.entries.len(), 4);
    assert_eq!(after_ckpt.last_seq, 4);

    let reopened = store.open("vase-atomic").expect("reopen checkpoint + tail");
    assert_eq!(reopened.entries.len(), 4);
    assert_eq!(reopened.entries[3].text, "flare the rim 2 mm");
    assert_eq!(reopened.turn_state, TurnState::Interrupted);
}

#[test]
fn path_traversal_provider_paths_and_retention_bounds_are_enforced() {
    let root = TempRoot::new("bounds-and-paths");
    let store = JournalStore::new(root.path()).expect("init store");

    for bad_id in [
        "",
        ".",
        "..",
        "../escape",
        "..\\escape",
        "sub/dir",
        "sub\\dir",
        "C:\\evil",
        "bad\0id",
        "bad id",
        "bad:id",
    ] {
        assert_eq!(
            store.open(bad_id).unwrap_err(),
            "journal_invalid_notebook_id",
            "expected invalid notebook id for {bad_id:?}"
        );
        assert_eq!(
            store
                .append(bad_id, event(1, EntryRole::User, "hi"))
                .unwrap_err(),
            "journal_invalid_notebook_id",
            "expected invalid notebook id on append for {bad_id:?}"
        );
        assert_eq!(
            store.delete(bad_id).unwrap_err(),
            "journal_invalid_notebook_id"
        );
    }

    // Forbidden provider-selected paths and authority/secret keys refused cleanly at RPC boundary.
    for forbidden in [
        json!({"op": "open", "root": root.path(), "notebook_id": "ok", "provider_path": "/etc/passwd"}),
        json!({"op": "open", "root": root.path(), "notebook_id": "ok", "file_path": "/tmp/evil"}),
        json!({"op": "append", "root": root.path(), "notebook_id": "ok", "event": {
            "seq": 1, "role": "user", "text": "hi", "api_key": "sk-secret"
        }}),
        json!({"op": "append", "root": root.path(), "notebook_id": "ok", "event": {
            "seq": 1, "role": "status", "text": "ok", "ticket": {"id": 1}
        }}),
        json!({"op": "append", "root": root.path(), "notebook_id": "ok", "event": {
            "seq": 1, "role": "status", "text": "ok", "opaque_reasoning": "hidden"
        }}),
        json!({"op": "append", "root": root.path(), "notebook_id": "ok", "event": {
            "seq": 1, "role": "status", "text": "ok", "mode": "build"
        }}),
    ] {
        let resp = journal_rpc(forbidden);
        assert_eq!(resp["status"], "failed");
        assert_eq!(resp["code"], "journal_forbidden_field");
    }

    // Oversized text / record rejected cleanly.
    let too_big = "a".repeat(MAX_TEXT_BYTES + 1);
    assert_eq!(
        store
            .append("size-test", event(1, EntryRole::User, &too_big))
            .unwrap_err(),
        "journal_record_too_large"
    );

    // Max records per notebook enforced.
    for seq in 1..=(MAX_RECORDS_PER_NOTEBOOK as u64) {
        let role = if seq % 2 == 1 {
            EntryRole::User
        } else {
            EntryRole::Assistant
        };
        store
            .append("rec-cap", event(seq, role, "step"))
            .expect("append within cap");
    }
    assert_eq!(
        store
            .append(
                "rec-cap",
                event(
                    (MAX_RECORDS_PER_NOTEBOOK as u64) + 1,
                    EntryRole::User,
                    "over"
                )
            )
            .unwrap_err(),
        "journal_record_limit"
    );

    // Max notebooks enforced under private root.
    for i in 1..MAX_NOTEBOOKS {
        let id = format!("nb-{i:03}");
        store
            .append(&id, event(1, EntryRole::User, "hello"))
            .expect("create notebook within cap");
    }
    assert_eq!(
        store
            .append("nb-overflow", event(1, EntryRole::User, "over"))
            .unwrap_err(),
        "journal_notebook_limit"
    );

    // Delete removes only the notebook file, never document objects, freeing a slot.
    let sentinel_doc = root.path().join("unrelated_document_marker.txt");
    fs::write(&sentinel_doc, b"document untouched").expect("write unrelated marker");
    let del = store.delete("nb-001").expect("delete notebook");
    assert!(del.deleted);
    assert!(!del.document_objects_touched);
    assert!(sentinel_doc.exists());
    assert_eq!(store.open("nb-001").unwrap_err(), "journal_not_found");

    store
        .append("nb-replacement", event(1, EntryRole::User, "new slot"))
        .expect("create after delete");
}

#[test]
fn c_abi_and_workflow_rpc_expose_list_open_append_checkpoint_delete_safely() {
    assert_eq!(narwhal_conversation_journal_abi(), 1);
    assert_eq!(narwhal_workflow_api_revision(), 12);

    let root = TempRoot::new("ffi-rpc");
    let mut scratch = vec![0u8; OUTPUT_CAPACITY];
    // Null pointer and undersized buffer must fail closed with -1.
    assert_eq!(
        unsafe {
            narwhal_conversation_journal_json(
                std::ptr::null(),
                0,
                scratch.as_mut_ptr(),
                OUTPUT_CAPACITY,
            )
        },
        -1
    );
    let sample = b"{}";
    assert_eq!(
        unsafe {
            narwhal_conversation_journal_json(
                sample.as_ptr(),
                sample.len(),
                scratch.as_mut_ptr(),
                16,
            )
        },
        -1
    );

    // Dedicated journal C ABI roundtrip.
    let a1 = journal_rpc(json!({
        "op": "append",
        "root": root.path(),
        "notebook_id": "ffi-vase",
        "event": {"seq": 1, "role": "user", "text": "make a tapered vase"}
    }));
    assert_eq!(a1["status"], "journal_appended");
    assert_eq!(a1["notebook"]["mode"], "review");
    assert_eq!(a1["notebook"]["pending_count"], 0);

    let a2 = workflow_rpc(
        0,
        json!({
            "op": "journal_append",
            "root": root.path(),
            "notebook_id": "ffi-vase",
            "event": {"seq": 2, "role": "status", "text": "batch applied", "provenance": {
                "document_context": DOC_A,
                "committed_objects": [{
                    "object_id": UUID_VASE,
                    "call_id": "c1",
                    "step_id": "vase",
                    "operation": "narwhal_model",
                    "undo_serial": 1
                }],
                "receipts": [{
                    "call_id": "c1",
                    "tool": "narwhal_model",
                    "source": "modeling_publication",
                    "applied": true,
                    "undo_performed": false,
                    "undo_serial": 1,
                    "object_ids": [UUID_VASE],
                    "confirmed": true
                }]
            }}
        }),
    );
    assert_eq!(a2["status"], "journal_appended");

    let a3 = journal_rpc(json!({
        "op": "append",
        "root": root.path(),
        "notebook_id": "ffi-vase",
        "event": {"seq": 3, "role": "assistant", "text": "inspect the rim"}
    }));
    assert_eq!(a3["status"], "journal_appended");

    let ck = workflow_rpc(
        0,
        json!({
            "op": "journal_checkpoint",
            "root": root.path(),
            "notebook_id": "ffi-vase"
        }),
    );
    assert_eq!(ck["status"], "journal_checkpointed");

    let list = journal_rpc(json!({"op": "list", "root": root.path()}));
    assert_eq!(list["status"], "journal_list");
    assert_eq!(list["notebooks"].as_array().unwrap().len(), 1);
    assert_eq!(list["notebooks"][0]["notebook_id"], "ffi-vase");
    assert_eq!(list["notebooks"][0]["mode"], "review");
    assert_eq!(list["notebooks"][0]["pending_count"], 0);

    let open = workflow_rpc(
        0,
        json!({
            "op": "journal_open",
            "root": root.path(),
            "notebook_id": "ffi-vase"
        }),
    );
    assert_eq!(open["status"], "journal_opened");
    assert_eq!(open["notebook"]["entries"].as_array().unwrap().len(), 3);
    assert_eq!(open["notebook"]["mode"], "review");
    assert_eq!(open["notebook"]["pending_count"], 0);

    let del = journal_rpc(json!({
        "op": "delete",
        "root": root.path(),
        "notebook_id": "ffi-vase"
    }));
    assert_eq!(del["status"], "journal_deleted");
    assert_eq!(del["result"]["deleted"], true);
    assert_eq!(del["result"]["document_objects_touched"], false);

    // Session-attached sanitized journal hooks via narwhal_workflow_json.
    let b = binding(DOC_A, Provider::OpenaiCompatible);
    let created = workflow_rpc(0, json!({"op": "create", "binding": b}));
    let handle = created["handle"].as_u64().expect("session handle");
    let ready = workflow_rpc(
        handle,
        json!({
            "op": "begin",
            "binding": b,
            "text": "make a tapered vase",
            "context": null,
            "timeout_ms": 30_000,
            "max_tokens": 512
        }),
    );
    let raw_done = serde_json::to_string(&json!({
        "choices": [{
            "finish_reason": "stop",
            "message": {"role": "assistant", "content": "inspect the rim"}
        }],
        "usage": {"completion_tokens": 4}
    }))
    .unwrap();
    let done = workflow_rpc(
        handle,
        json!({
            "op": "complete",
            "binding": b,
            "token": ready["token"],
            "raw": raw_done,
            "failure": null
        }),
    );
    assert_eq!(done["status"], "completed");

    let sess_events = workflow_rpc(handle, json!({"op": "journal_session_events"}));
    assert_eq!(sess_events["status"], "journal_session_events");
    assert_eq!(sess_events["events"].as_array().unwrap().len(), 2);
    assert_eq!(sess_events["mode"], "review");
    assert_eq!(sess_events["pending_count"], 0);

    // Calling cancel on an already-idle conversation must not add a bogus cancellation entry.
    assert_eq!(
        workflow_rpc(handle, json!({"op": "cancel"}))["status"],
        "cancelled"
    );
    let after_idle_cancel = workflow_rpc(handle, json!({"op": "journal_session_events"}));
    assert_eq!(after_idle_cancel["events"].as_array().unwrap().len(), 2);

    // Failed flush restores buffered events so a subsequent valid flush persists them.
    let bad_flush = workflow_rpc(
        handle,
        json!({
            "op": "journal_flush_session",
            "root": root.path(),
            "notebook_id": "../escape"
        }),
    );
    assert_eq!(bad_flush["status"], "failed");
    assert_eq!(bad_flush["code"], "journal_invalid_notebook_id");

    let flushed = workflow_rpc(
        handle,
        json!({
            "op": "journal_flush_session",
            "root": root.path(),
            "notebook_id": "ffi-session-vase"
        }),
    );
    assert_eq!(flushed["status"], "journal_session_flushed");
    assert_eq!(flushed["notebook"]["entries"].as_array().unwrap().len(), 2);
    assert_eq!(flushed["notebook"]["mode"], "review");
    assert_eq!(flushed["notebook"]["pending_count"], 0);
    assert_eq!(
        workflow_rpc(handle, json!({"op": "close"}))["status"],
        "closed"
    );
}
