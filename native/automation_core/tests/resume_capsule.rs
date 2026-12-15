//! A8 — Authority-free bounded resume capsules and stale-document refusal:
//! bounded intent, committed object UUIDs, receipt provenance, unresolved work,
//! zero serialized credentials/tickets/image-consent/Build-authority,
//! deterministic serialize/parse/resume vectors for changed documents, deleted
//! objects, and replayed calls, and fresh-read/fresh-authority enforcement.

use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::modeling::{Context as ModelingContext, Mode, Ticket};
use narwhal_automation::provider::{Provider, ToolResult};
use narwhal_automation::resume_capsule::{
    CommittedObject, DocumentAnchor, MAX_CAPSULE_BYTES, MAX_INTENT_ITEMS, ReceiptProvenance,
    ReceiptSource, ResumeCapsule, ResumeDocumentState, SCHEMA, UnresolvedItem, UnresolvedKind,
    VERSION,
};
use serde_json::{Value, json};

const UUID_A: &str = "00000000-0000-0000-0000-00000000000a";
const UUID_B: &str = "00000000-0000-0000-0000-00000000000b";
const DOC_A: &str = "0000000000000000000000000000000a";
const DOC_B: &str = "0000000000000000000000000000000b";

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn modeling_ctx(doc: &str, fp: &str, serial: u64) -> ModelingContext {
    ModelingContext {
        document_session: doc.into(),
        fingerprint: fp.into(),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: serial,
    }
}

fn ok_box_batch() -> Value {
    json!({
        "label": "part",
        "steps": [{
            "id": "part",
            "name": "Part",
            "publish": true,
            "replace": null,
            "action": {"op": "box", "origin": [0, 0, 0], "size": [4, 8, 12]}
        }]
    })
}

fn raw_tool(id: &str, name: &str, args: &Value) -> String {
    serde_json::to_string(&json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}
                }]
            }
        }],
        "usage": {"completion_tokens": 12}
    }))
    .unwrap()
}

fn raw_text(text: &str) -> String {
    serde_json::to_string(&json!({
        "choices": [{
            "finish_reason": "stop",
            "message": {"role": "assistant", "content": text}
        }],
        "usage": {"completion_tokens": 6}
    }))
    .unwrap()
}

fn receipt_for(uuid: &str, undo_serial: u64) -> Value {
    json!({
        "applied": true,
        "undo_serial": undo_serial,
        "objects": [{
            "step": "part",
            "object_id": uuid,
            "valid": true,
            "solid": true,
            "airtight": true,
            "volume": 384.0,
            "bounds": [[0, 0, 0], [4, 8, 12]]
        }]
    })
}

fn turn_tool(
    c: &mut Conversation,
    b: &Binding,
    text: Option<&str>,
    id: &str,
    name: &str,
    args: &Value,
) -> (Token, Value) {
    let ready = c
        .begin(
            b.clone(),
            text.map(str::to_owned),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let out = c.complete(tok.clone(), b.clone(), Some(raw_tool(id, name, args)), None);
    (tok, out)
}

fn apply_modeling_box(
    c: &mut Conversation,
    b: &Binding,
    prompt: &str,
    call_id: &str,
    fp: &str,
    uuid: &str,
    serials: (u64, u64),
) -> (Token, Ticket) {
    let (prior_serial, new_serial) = serials;
    let (tok, out) = turn_tool(
        c,
        b,
        Some(prompt),
        call_id,
        "narwhal_model",
        &ok_box_batch(),
    );
    assert_eq!(out["status"], "tool_calls");
    let ctx = modeling_ctx(&b.document_context, fp, prior_serial);
    let staged = c
        .stage_modeling(tok.clone(), b.clone(), call_id.into(), ctx.clone())
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    if staged["status"] == "modeling_review_required" {
        c.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
            .unwrap();
    }
    c.consume_modeling(ticket.clone(), b.clone(), ctx).unwrap();
    let rec = receipt_for(uuid, new_serial);
    c.modeling_publication(ticket.clone(), b.clone(), rec.clone(), false)
        .unwrap();
    c.results(
        tok.clone(),
        b.clone(),
        vec![ToolResult {
            call_id: call_id.into(),
            is_error: false,
            output: rec,
        }],
    )
    .unwrap();
    (tok, ticket)
}

fn doc_state(doc: &str, fp: &str, serial: Option<u64>, uuids: Vec<&str>) -> ResumeDocumentState {
    ResumeDocumentState {
        document_context: doc.into(),
        document_fingerprint: fp.into(),
        units: "Millimeters".into(),
        undo_top_serial: serial,
        existing_object_ids: uuids.into_iter().map(str::to_owned).collect(),
        current_read_verified: true,
        existing_object_ids_complete: None,
    }
}

#[test]
fn capsule_never_serializes_credentials_tickets_image_consent_or_build_authority() {
    let fp = "a".repeat(64);
    let mut b = binding(DOC_A);
    b.config.credential_env = "SECRET_CANARY_CRED_ENV".into();
    b.config.endpoint = "http://127.0.0.1:9999/secret-endpoint".into();

    let mut c = Conversation::new(1, b.clone()).unwrap();
    // Explicitly enable Build authority before exporting.
    c.modeling_mode(Mode::Build).unwrap();

    // Commit one modeling batch so receipts and committed UUIDs are populated.
    let (_tok1, _ticket1) =
        apply_modeling_box(&mut c, &b, "Build base block", "c1", &fp, UUID_A, (0, 1));

    // Grant one-shot image sharing consent and leave a pending capture + modeling ticket.
    let (vis_tok, vis_out) = turn_tool(
        &mut c,
        &b,
        Some("Capture viewport"),
        "cap1",
        "narwhal_capture_view",
        &json!({}),
    );
    assert_eq!(vis_out["status"], "tool_calls");
    c.decide_visual(vis_tok, b.clone(), "cap1".into(), true)
        .unwrap();

    let capsule = c
        .export_resume_capsule(
            Some(fp.clone()),
            Some("Millimeters".into()),
            Some(1),
            vec!["Add mounting flange".into()],
        )
        .unwrap();
    let encoded_a = capsule.to_json().unwrap();
    let encoded_b = capsule.to_json().unwrap();
    assert_eq!(
        encoded_a, encoded_b,
        "capsule serialization must be deterministic"
    );
    assert!(encoded_a.len() <= MAX_CAPSULE_BYTES);

    // Negative canary checks: none of these secrets or authority artifacts may appear.
    for forbidden in [
        "SECRET_CANARY_CRED_ENV",
        "secret-endpoint",
        "credential_env",
        "visual_permits",
        "image_consent",
        "viewport_image",
        "build_authority",
        "modeling_mode",
        "decision_token",
        "\"ticket\"",
        "\"build\"",
    ] {
        assert!(
            !encoded_a.contains(forbidden),
            "serialized capsule leaked forbidden token {forbidden}: {encoded_a}"
        );
    }

    assert!(!capsule.authority_carried);
    assert!(capsule.requires_current_reads);
    assert!(capsule.requires_fresh_authority);
    assert_eq!(capsule.committed_objects.len(), 1);
    assert_eq!(capsule.committed_objects[0].object_id, UUID_A);
    assert_eq!(capsule.receipts.len(), 1);
    assert_eq!(capsule.receipts[0].call_id, "c1");
    assert!(
        capsule
            .unresolved_work
            .iter()
            .any(|item| item.kind == UnresolvedKind::PendingToolCalls)
    );
    assert!(
        capsule
            .unresolved_work
            .iter()
            .any(|item| item.kind == UnresolvedKind::UserFollowUp
                && item.summary == "Add mounting flange")
    );

    // Roundtrip parse succeeds identically.
    let parsed = ResumeCapsule::parse_json(&encoded_a).unwrap();
    assert_eq!(parsed, capsule);

    // Injecting forbidden fields (top-level or nested) fails closed.
    let base: Value = serde_json::from_str(&encoded_a).unwrap();
    for key in [
        "credential_env",
        "api_key",
        "ticket",
        "decision_token",
        "visual_permits",
        "image_consent",
        "build_authority",
        "modeling_mode",
        "mode",
        "approved",
    ] {
        let mut tampered = base.clone();
        tampered[key] = json!(true);
        assert_eq!(
            ResumeCapsule::parse_json(&tampered.to_string()).unwrap_err(),
            "capsule_forbidden_field",
            "top-level {key}"
        );

        let mut nested = base.clone();
        nested["document"][key] = json!("injected");
        assert_eq!(
            ResumeCapsule::parse_json(&nested.to_string()).unwrap_err(),
            "capsule_forbidden_field",
            "nested {key}"
        );
    }
}

#[test]
fn stale_document_and_deleted_object_vectors_refuse_resume() {
    let fp_v1 = "a".repeat(64);
    let fp_v2 = "b".repeat(64);
    let b = binding(DOC_A);
    let mut c = Conversation::new(2, b.clone()).unwrap();
    apply_modeling_box(&mut c, &b, "Create bracket", "c1", &fp_v1, UUID_A, (0, 1));

    let capsule_json = c
        .export_resume_capsule(
            Some(fp_v1.clone()),
            Some("Millimeters".into()),
            Some(1),
            vec![],
        )
        .unwrap()
        .to_json()
        .unwrap();
    let capsule = ResumeCapsule::parse_json(&capsule_json).unwrap();

    let mut resumed = Conversation::new(3, b.clone()).unwrap();

    // 1. Missing current read verification -> refused.
    let mut unverified = doc_state(DOC_A, &fp_v1, Some(1), vec![UUID_A]);
    unverified.current_read_verified = false;
    assert_eq!(
        resumed
            .resume_from_capsule(b.clone(), capsule.clone(), unverified)
            .unwrap_err(),
        "resume_current_read_required"
    );

    // 2. Changed document context -> refused.
    let b_other = binding(DOC_B);
    assert_eq!(
        resumed
            .resume_from_capsule(
                b_other,
                capsule.clone(),
                doc_state(DOC_B, &fp_v1, Some(1), vec![UUID_A])
            )
            .unwrap_err(),
        "resume_document_changed"
    );

    // 3. Binding document_context disagrees with current document_context -> refused.
    assert_eq!(
        resumed
            .resume_from_capsule(
                b.clone(),
                capsule.clone(),
                doc_state(DOC_B, &fp_v1, Some(1), vec![UUID_A])
            )
            .unwrap_err(),
        "resume_document_context_mismatch"
    );

    // 4. Changed document fingerprint -> refused.
    assert_eq!(
        resumed
            .resume_from_capsule(
                b.clone(),
                capsule.clone(),
                doc_state(DOC_A, &fp_v2, Some(1), vec![UUID_A])
            )
            .unwrap_err(),
        "resume_document_changed"
    );

    // 5. Changed units -> refused.
    let mut wrong_units = doc_state(DOC_A, &fp_v1, Some(1), vec![UUID_A]);
    wrong_units.units = "Inches".into();
    assert_eq!(
        resumed
            .resume_from_capsule(b.clone(), capsule.clone(), wrong_units)
            .unwrap_err(),
        "resume_document_changed"
    );

    // 6. Changed undo serial -> refused.
    assert_eq!(
        resumed
            .resume_from_capsule(
                b.clone(),
                capsule.clone(),
                doc_state(DOC_A, &fp_v1, Some(2), vec![UUID_A])
            )
            .unwrap_err(),
        "resume_document_changed"
    );

    // 7. Deleted committed object UUID -> refused.
    assert_eq!(
        resumed
            .resume_from_capsule(
                b.clone(),
                capsule.clone(),
                doc_state(DOC_A, &fp_v1, Some(1), vec![UUID_B])
            )
            .unwrap_err(),
        "resume_committed_object_missing"
    );

    // 8. Reads not authorized in binding -> refused.
    let mut no_reads = b.clone();
    no_reads.allow_reads = false;
    assert_eq!(
        resumed
            .resume_from_capsule(
                no_reads,
                capsule.clone(),
                doc_state(DOC_A, &fp_v1, Some(1), vec![UUID_A])
            )
            .unwrap_err(),
        "resume_reads_not_authorized"
    );

    // 9. Exact matching current read with uppercase UUID succeeds (case-insensitive UUID match).
    let upper_uuid = UUID_A.to_ascii_uppercase();
    let ok = resumed
        .resume_from_capsule(
            b,
            capsule,
            doc_state(DOC_A, &fp_v1, Some(1), vec![upper_uuid.as_str()]),
        )
        .unwrap();
    assert_eq!(ok["status"], "resumed");
    assert_eq!(ok["authority_carried"], false);
    assert_eq!(ok["modeling_mode"], "review");
    assert_eq!(ok["requires_current_reads"], true);
    assert_eq!(ok["requires_fresh_authority"], true);
}

#[test]
fn resume_refuses_replayed_calls_and_requires_fresh_review_and_visual_authority() {
    let fp = "c".repeat(64);
    let b = binding(DOC_A);
    let mut orig = Conversation::new(10, b.clone()).unwrap();
    orig.modeling_mode(Mode::Build).unwrap();
    let (old_tok, old_ticket) =
        apply_modeling_box(&mut orig, &b, "Build part A", "c1", &fp, UUID_A, (0, 1));

    let capsule_json = orig
        .export_resume_capsule(
            Some(fp.clone()),
            Some("Millimeters".into()),
            Some(1),
            vec![],
        )
        .unwrap()
        .to_json()
        .unwrap();
    let capsule = ResumeCapsule::parse_json(&capsule_json).unwrap();

    // Even if the destination conversation was previously in Build mode,
    // resuming MUST reset it to Review mode.
    let mut target = Conversation::new(11, b.clone()).unwrap();
    target.modeling_mode(Mode::Build).unwrap();
    let resumed = target
        .resume_from_capsule(
            b.clone(),
            capsule,
            doc_state(DOC_A, &fp, Some(1), vec![UUID_A]),
        )
        .unwrap();
    assert_eq!(resumed["status"], "resumed");
    assert_eq!(resumed["modeling_mode"], "review");

    // 1. Old token / ticket from before resume are stale.
    assert_eq!(
        target
            .stage_modeling(old_tok, b.clone(), "c1".into(), modeling_ctx(DOC_A, &fp, 1),)
            .unwrap_err(),
        "stale_modeling_ticket"
    );
    assert_eq!(
        target
            .consume_modeling(old_ticket, b.clone(), modeling_ctx(DOC_A, &fp, 1))
            .unwrap_err(),
        "stale_modeling_ticket"
    );

    // 2. Replaying call_id "c1" after resume is refused.
    let (_, replay_out) = turn_tool(
        &mut target,
        &b,
        Some("Continue"),
        "c1",
        "narwhal_model",
        &ok_box_batch(),
    );
    assert_eq!(replay_out["status"], "failed");
    assert_eq!(replay_out["code"], "replayed_tool_call");

    // 3. A fresh call_id ("c2") MUST require fresh Review approval (never Build).
    let (tok2, out2) = turn_tool(
        &mut target,
        &b,
        Some("Add second block"),
        "c2",
        "narwhal_model",
        &ok_box_batch(),
    );
    assert_eq!(out2["status"], "tool_calls");
    let staged = target
        .stage_modeling(
            tok2.clone(),
            b.clone(),
            "c2".into(),
            modeling_ctx(DOC_A, &fp, 1),
        )
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    target.cancel();

    // 4. Viewport capture after resume requires fresh one-shot consent.
    let (vis_tok, vis_out) = turn_tool(
        &mut target,
        &b,
        Some("Inspect viewport"),
        "cap_after_resume",
        "narwhal_capture_view",
        &json!({}),
    );
    assert_eq!(vis_out["status"], "tool_calls");
    assert_eq!(
        target
            .resolve_call(&vis_tok, b.clone(), "cap_after_resume")
            .unwrap()["allowed"],
        false
    );
    assert_eq!(
        target
            .results(
                vis_tok,
                b,
                vec![ToolResult {
                    call_id: "cap_after_resume".into(),
                    is_error: false,
                    output: json!({
                        "kind": "viewport_image",
                        "mime_type": "image/jpeg",
                        "data": "/9j/AAAAAAAAAAA=",
                        "width": 16,
                        "height": 16,
                        "scope": "active_viewport_only",
                        "geometry_validity_verified": false
                    }),
                }]
            )
            .unwrap_err(),
        "viewport_sharing_not_approved"
    );
}

#[test]
fn crafted_capsule_without_spent_list_still_blocks_receipt_and_object_call_replay() {
    let fp = "d".repeat(64);
    let b = binding(DOC_A);
    let crafted = ResumeCapsule {
        schema: SCHEMA.into(),
        version: VERSION,
        document: DocumentAnchor {
            document_context: DOC_A.into(),
            document_fingerprint: Some(fp.clone()),
            units: Some("Millimeters".into()),
            undo_top_serial: Some(1),
        },
        user_intent: vec!["Build part".into()],
        omitted_intents: 0,
        committed_objects: vec![CommittedObject {
            object_id: UUID_A.into(),
            call_id: "obj_call".into(),
            step_id: Some("part".into()),
            operation: "narwhal_model".into(),
            undo_serial: Some(1),
        }],
        receipts: vec![ReceiptProvenance {
            call_id: "receipt_call".into(),
            tool: "narwhal_model".into(),
            source: ReceiptSource::ModelingPublication,
            applied: true,
            undo_performed: false,
            undo_serial: Some(1),
            object_ids: vec![UUID_A.into()],
            confirmed: true,
        }],
        unresolved_work: vec![UnresolvedItem {
            kind: UnresolvedKind::UserFollowUp,
            summary: "Verify clearance".into(),
            related_call_id: None,
        }],
        // Deliberately empty spent_call_ids to prove resume still seeds receipt & object call IDs.
        spent_call_ids: vec![],
        authority_carried: false,
        requires_current_reads: true,
        requires_fresh_authority: true,
    };

    let mut c = Conversation::new(20, b.clone()).unwrap();
    c.resume_from_capsule(
        b.clone(),
        crafted,
        doc_state(DOC_A, &fp, Some(1), vec![UUID_A]),
    )
    .unwrap();

    for replayed in ["obj_call", "receipt_call"] {
        let (_, out) = turn_tool(
            &mut c,
            &b,
            Some("Retry"),
            replayed,
            "narwhal_model",
            &ok_box_batch(),
        );
        assert_eq!(out["status"], "failed", "{replayed}");
        assert_eq!(out["code"], "replayed_tool_call", "{replayed}");
    }
}

#[test]
fn intent_history_is_bounded_and_oversized_or_busy_resume_is_refused() {
    let b = binding(DOC_A);
    let mut c = Conversation::new(30, b.clone()).unwrap();
    for i in 0..(MAX_INTENT_ITEMS + 3) {
        let ready = c
            .begin(
                b.clone(),
                Some(format!("User intent step {i}")),
                Value::Null,
                60_000,
                2048,
            )
            .unwrap();
        let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
        let out = c.complete(tok, b.clone(), Some(raw_text("ack")), None);
        assert_eq!(out["status"], "completed");
    }

    let capsule = c
        .export_resume_capsule(
            Some("e".repeat(64)),
            Some("Millimeters".into()),
            None,
            vec![],
        )
        .unwrap();
    assert_eq!(capsule.user_intent.len(), MAX_INTENT_ITEMS);
    assert_eq!(capsule.omitted_intents, 3);
    assert_eq!(capsule.user_intent[0], "User intent step 3");

    // Oversized JSON payload is refused before deserialization.
    let huge = " ".repeat(MAX_CAPSULE_BYTES + 1);
    assert_eq!(
        ResumeCapsule::parse_json(&huge).unwrap_err(),
        "capsule_size_budget"
    );

    // Busy conversation refuses resume.
    c.begin(
        b.clone(),
        Some("in flight".into()),
        Value::Null,
        60_000,
        2048,
    )
    .unwrap();
    assert_eq!(
        c.resume_from_capsule(b, capsule, doc_state(DOC_A, &"e".repeat(64), None, vec![]))
            .unwrap_err(),
        "resume_busy"
    );
}

#[test]
fn ffi_export_and_resume_capsule_roundtrip_and_stale_refusal() {
    fn rpc(handle: u64, value: Value) -> Value {
        let raw = serde_json::to_vec(&value).unwrap();
        let mut out = vec![0u8; 524_288];
        let size = unsafe {
            narwhal_automation::narwhal_workflow_json(
                handle,
                raw.as_ptr(),
                raw.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert!(size > 0);
        serde_json::from_slice(&out[..size as usize]).unwrap()
    }

    let b = binding(DOC_A);
    let created = rpc(0, json!({"op": "create", "binding": b}));
    assert_eq!(created["status"], "created");
    let handle = created["handle"].as_u64().unwrap();

    let exported = rpc(
        handle,
        json!({
            "op": "export_resume_capsule",
            "document_fingerprint": "f".repeat(64),
            "units": "Millimeters",
            "undo_top_serial": 0,
            "unresolved_notes": ["Inspect flange thickness"]
        }),
    );
    assert_eq!(exported["status"], "resume_capsule");
    assert_eq!(exported["authority_carried"], false);
    assert_eq!(exported["requires_current_reads"], true);
    assert_eq!(exported["requires_fresh_authority"], true);
    let capsule_json = exported["capsule_json"].as_str().unwrap().to_owned();

    // Changed fingerprint via FFI fails closed with stale_context diagnostic.
    let stale = rpc(
        handle,
        json!({
            "op": "resume_from_capsule",
            "binding": b,
            "capsule_json": capsule_json,
            "current": {
                "document_context": DOC_A,
                "document_fingerprint": "0".repeat(64),
                "units": "Millimeters",
                "undo_top_serial": 0,
                "existing_object_ids": [],
                "current_read_verified": true
            }
        }),
    );
    assert_eq!(stale["status"], "failed");
    assert_eq!(stale["code"], "resume_document_changed");
    assert_eq!(stale["diagnostic"]["category"], "stale_context");
    assert_eq!(stale["diagnostic"]["automatic_retry"], false);

    // Matching current read via FFI succeeds in Review mode.
    let resumed = rpc(
        handle,
        json!({
            "op": "resume_from_capsule",
            "binding": b,
            "capsule_json": capsule_json,
            "current": {
                "document_context": DOC_A,
                "document_fingerprint": "f".repeat(64),
                "units": "Millimeters",
                "undo_top_serial": 0,
                "existing_object_ids": [],
                "current_read_verified": true
            }
        }),
    );
    assert_eq!(resumed["status"], "resumed");
    assert_eq!(resumed["authority_carried"], false);
    assert_eq!(resumed["modeling_mode"], "review");

    // Diagnostics trace records both checkpoint success statuses and parse/stale errors.
    let bad_parse = rpc(
        handle,
        json!({
            "op": "resume_from_capsule",
            "binding": b,
            "capsule_json": "{\"ticket\":\"forbidden\"}",
            "current": {
                "document_context": DOC_A,
                "document_fingerprint": "f".repeat(64),
                "units": "Millimeters",
                "undo_top_serial": 0,
                "existing_object_ids": [],
                "current_read_verified": true
            }
        }),
    );
    assert_eq!(bad_parse["status"], "failed");
    assert_eq!(bad_parse["code"], "capsule_forbidden_field");

    let diag = rpc(handle, json!({"op": "diagnostics"}));
    let events = diag["events"].as_array().unwrap();
    assert!(events.iter().any(|e| {
        e["operation"] == "export_resume_capsule" && e["response"]["status"] == "resume_capsule"
    }));
    assert!(events.iter().any(|e| {
        e["operation"] == "resume_from_capsule" && e["response"]["status"] == "resumed"
    }));
    assert!(events.iter().any(|e| {
        e["operation"] == "resume_from_capsule"
            && e["response"]["error"] == "capsule_forbidden_field"
    }));

    assert_eq!(rpc(handle, json!({"op": "close"}))["status"], "closed");
}

#[test]
fn reexport_after_resume_preserves_provenance_and_inflight_modeling_blocks_resume() {
    let fp = "a".repeat(64);
    let b = binding(DOC_A);
    let mut orig = Conversation::new(40, b.clone()).unwrap();
    apply_modeling_box(&mut orig, &b, "Create part", "c1", &fp, UUID_A, (0, 1));

    let first_capsule = orig
        .export_resume_capsule(
            Some(fp.clone()),
            Some("Millimeters".into()),
            Some(1),
            vec![],
        )
        .unwrap();

    // Resume into a new conversation and immediately re-export without new mutations.
    let mut resumed = Conversation::new(41, b.clone()).unwrap();
    resumed
        .resume_from_capsule(
            b.clone(),
            first_capsule.clone(),
            doc_state(DOC_A, &fp, Some(1), vec![UUID_A]),
        )
        .unwrap();
    let second_capsule = resumed
        .export_resume_capsule(
            Some(fp.clone()),
            Some("Millimeters".into()),
            Some(1),
            vec![],
        )
        .unwrap();
    assert_eq!(
        second_capsule.committed_objects,
        first_capsule.committed_objects
    );
    assert_eq!(second_capsule.receipts, first_capsule.receipts);
    assert_eq!(second_capsule.spent_call_ids, first_capsule.spent_call_ids);

    // An in-flight external modeling ticket (consumed, awaiting publication) blocks resume.
    let batch: narwhal_automation::modeling::Batch =
        serde_json::from_value(ok_box_batch()).unwrap();
    let ctx = modeling_ctx(DOC_A, &fp, 1);
    let staged = resumed
        .external_modeling(b.clone(), "ext_1".into(), batch, ctx.clone())
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    resumed
        .decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
        .unwrap();
    resumed.consume_modeling(ticket, b.clone(), ctx).unwrap();
    assert_eq!(
        resumed
            .resume_from_capsule(
                b,
                second_capsule,
                doc_state(DOC_A, &fp, Some(1), vec![UUID_A]),
            )
            .unwrap_err(),
        "resume_busy"
    );
}

#[test]
fn missing_fingerprint_is_refused_on_resume_even_with_matching_document_context() {
    let fp = "a".repeat(64);
    let b = binding(DOC_A);
    let mut c = Conversation::new(50, b.clone()).unwrap();
    apply_modeling_box(&mut c, &b, "Create part", "c1", &fp, UUID_A, (0, 1));

    // Exporting without a fingerprint after a mutation yields document_fingerprint = None.
    let no_fp_json = c
        .export_resume_capsule(None, Some("Millimeters".into()), Some(1), vec![])
        .unwrap()
        .to_json()
        .unwrap();
    let no_fp_capsule = ResumeCapsule::parse_json(&no_fp_json).unwrap();
    assert!(no_fp_capsule.document.document_fingerprint.is_none());

    // Resuming a capsule without a document_fingerprint fails closed even when document_context matches.
    let mut target = Conversation::new(51, b.clone()).unwrap();
    assert_eq!(
        target
            .resume_from_capsule(
                b,
                no_fp_capsule,
                doc_state(DOC_A, &"b".repeat(64), Some(1), vec![UUID_A]),
            )
            .unwrap_err(),
        "resume_document_fingerprint_required"
    );
}

#[test]
fn undo_in_later_turn_prunes_retained_committed_object_and_allows_post_undo_resume() {
    let fp_after_create = "a".repeat(64);
    let fp_after_undo = "b".repeat(64);
    let b = binding(DOC_A);
    let mut c = Conversation::new(60, b.clone()).unwrap();

    // Turn 1: create box at serial 1.
    apply_modeling_box(
        &mut c,
        &b,
        "Create part",
        "c1",
        &fp_after_create,
        UUID_A,
        (0, 1),
    );

    // Turn 2: explicit "undo" triggers archive_gate_provenance() on begin, then undoes serial 1.
    let undo_batch = json!({
        "label": "undo",
        "steps": [{
            "id": "undo_1",
            "name": "Undo",
            "publish": true,
            "replace": null,
            "action": {"op": "undo"}
        }]
    });
    let (undo_tok, undo_out) =
        turn_tool(&mut c, &b, Some("undo"), "c2", "narwhal_model", &undo_batch);
    assert_eq!(undo_out["status"], "tool_calls");
    let undo_ctx = modeling_ctx(DOC_A, &fp_after_create, 1);
    let staged = c
        .stage_modeling(undo_tok.clone(), b.clone(), "c2".into(), undo_ctx.clone())
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    c.decide_modeling(ticket.clone(), b.clone(), undo_ctx.clone(), true)
        .unwrap();
    c.consume_modeling(ticket.clone(), b.clone(), undo_ctx)
        .unwrap();
    let undo_receipt = json!({
        "applied": true,
        "undo_performed": true,
        "objects": []
    });
    c.modeling_publication(ticket, b.clone(), undo_receipt.clone(), false)
        .unwrap();
    c.results(
        undo_tok,
        b.clone(),
        vec![ToolResult {
            call_id: "c2".into(),
            is_error: false,
            output: undo_receipt,
        }],
    )
    .unwrap();

    // Export capsule after undo: undone object UUID_A must be pruned from committed_objects.
    let capsule = c
        .export_resume_capsule(
            Some(fp_after_undo.clone()),
            Some("Millimeters".into()),
            Some(0),
            vec![],
        )
        .unwrap();
    assert!(
        capsule.committed_objects.is_empty(),
        "undone object must not remain in committed_objects: {:?}",
        capsule.committed_objects
    );

    // Resuming against the valid post-Undo document (empty object list) succeeds.
    let mut resumed = Conversation::new(61, b.clone()).unwrap();
    let ok = resumed
        .resume_from_capsule(
            b,
            capsule,
            doc_state(DOC_A, &fp_after_undo, Some(0), vec![]),
        )
        .unwrap();
    assert_eq!(ok["status"], "resumed");
    assert_eq!(ok["committed_objects"], 0);
}

#[test]
fn inflight_external_export_blocks_resume_and_external_modeling_refuses_spent_id() {
    let fp = "a".repeat(64);
    let b = binding(DOC_A);
    let mut orig = Conversation::new(70, b.clone()).unwrap();
    apply_modeling_box(&mut orig, &b, "Create part", "c1", &fp, UUID_A, (0, 1));
    let capsule = orig
        .export_resume_capsule(
            Some(fp.clone()),
            Some("Millimeters".into()),
            Some(1),
            vec![],
        )
        .unwrap();

    // Resume into target, then stage an external export -> resume must be refused as busy.
    let mut target = Conversation::new(71, b.clone()).unwrap();
    target
        .resume_from_capsule(
            b.clone(),
            capsule.clone(),
            doc_state(DOC_A, &fp, Some(1), vec![UUID_A]),
        )
        .unwrap();

    // Replaying spent call ID "c1" through external_modeling is refused.
    let batch: narwhal_automation::modeling::Batch =
        serde_json::from_value(ok_box_batch()).unwrap();
    assert_eq!(
        target
            .external_modeling(b.clone(), "c1".into(), batch, modeling_ctx(DOC_A, &fp, 1))
            .unwrap_err(),
        "modeling_call_replayed"
    );

    let export_req = narwhal_automation::export_action::Request {
        object_ids: vec![UUID_A.into()],
        format: narwhal_automation::export_action::Format::Step,
    };
    target
        .external_export(
            b.clone(),
            "exp_1".into(),
            export_req,
            modeling_ctx(DOC_A, &fp, 1),
        )
        .unwrap();
    assert_eq!(
        target
            .resume_from_capsule(b, capsule, doc_state(DOC_A, &fp, Some(1), vec![UUID_A]))
            .unwrap_err(),
        "resume_busy"
    );
}
