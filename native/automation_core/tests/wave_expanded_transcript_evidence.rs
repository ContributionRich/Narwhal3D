// SPDX-License-Identifier: GPL-3.0-or-later

//! Independent literal integration tests for Issue #661:
//! Native semantic transcript evidence blocks bound to opaque local
//! fingerprints and receipt identity, remaining honest after edits,
//! same-UUID geometry replacements, Undo, double receipts, and
//! reopening authority-free history.

use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::export_action::{
    Format, Outcome as ExportOutcome, Request as ExportRequest,
};
use narwhal_automation::modeling::{Batch, Context as ModelingContext, Ticket};
use narwhal_automation::narwhal_workflow_json;
use narwhal_automation::provider::Provider;
use narwhal_automation::resume_capsule::ResumeDocumentState;
use narwhal_automation::transcript_evidence::{
    BlockKind, HostContextSync, HostEditEvent, HostReadBatch, HostReceipt, HostUndoEvent,
    ObjectFingerprintUpdate, ObjectReadObservation, ReceiptSource, TranscriptBlock,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const OUTPUT_CAPACITY: usize = 524_288;
const DOC_A: &str = "0000000000000000000000000000000a";
const DOC_B: &str = "0000000000000000000000000000000b";
const UUID_CYL: &str = "11111111-1111-1111-1111-111111111111";
const UUID_BOX: &str = "22222222-2222-2222-2222-222222222222";
const UUID_ALT: &str = "33333333-3333-3333-3333-333333333333";

fn fp_hex(ch: char) -> String {
    ch.to_string().repeat(64)
}

fn test_binding(doc: &str, allow_reads: bool) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture-model".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: allow_reads,
        },
        document_context: doc.into(),
        allow_reads,
    }
}

fn modeling_ctx(doc: &str, fp_char: char, serial: u64) -> ModelingContext {
    ModelingContext {
        document_session: doc.into(),
        fingerprint: fp_hex(fp_char),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: serial,
    }
}

fn rpc(handle: u64, payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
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
    assert!(
        size > 0 && (size as usize) <= output.len(),
        "FFI size={size}"
    );
    serde_json::from_slice(&output[..size as usize]).unwrap()
}

fn raw_text_reply(text: &str) -> String {
    json!({
        "choices": [{
            "finish_reason": "stop",
            "message": {"role": "assistant", "content": text}
        }],
        "usage": {"completion_tokens": 12}
    })
    .to_string()
}

fn raw_tool_reply(id: &str, name: &str, args: &Value, prose: Option<&str>) -> String {
    json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": prose,
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}
                }]
            }
        }],
        "usage": {"completion_tokens": 24}
    })
    .to_string()
}

fn cylinder_batch() -> Batch {
    serde_json::from_value(json!({
        "label": "cylinder_part",
        "steps": [{
            "id": "cyl",
            "name": "CylinderPart",
            "publish": true,
            "replace": null,
            "action": {"op": "cylinder", "center": [0, 0, 0], "radius": 5.0, "height": 10.0}
        }]
    }))
    .unwrap()
}

fn cylinder_receipt(uuid: &str, undo_serial: u64, obj_fp: Option<&str>) -> Value {
    let volume = std::f64::consts::PI * 25.0 * 10.0;
    let mut obj = json!({
        "step": "cyl",
        "object_id": uuid,
        "valid": true,
        "solid": true,
        "airtight": true,
        "volume": volume,
        "bounds": [[-5.0, -5.0, 0.0], [5.0, 5.0, 10.0]]
    });
    if let Some(fp) = obj_fp {
        obj["object_fingerprint"] = json!(fp);
    }
    json!({
        "applied": true,
        "undo_serial": undo_serial,
        "objects": [obj]
    })
}

fn blocks_of(snapshot: &Value) -> Vec<TranscriptBlock> {
    serde_json::from_value(snapshot["blocks"].clone()).unwrap()
}

#[test]
fn provider_prose_airtight_and_exported_without_receipt_stays_unverified_provider_claim() {
    let b = test_binding(DOC_A, true);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    let ready = conv
        .begin(
            b.clone(),
            Some("Build a cylinder and export it".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let completed = conv.complete(
        tok,
        b.clone(),
        Some(raw_text_reply("airtight and exported")),
        None,
    );
    assert_eq!(completed["status"], "completed");

    let snap1 = conv.transcript_evidence();
    let blocks1 = blocks_of(&snap1);
    assert_eq!(blocks1.len(), 1);
    assert_eq!(blocks1[0].kind, BlockKind::ProviderClaim);
    assert!(!blocks1[0].exact_verified);
    assert!(!blocks1[0].exported);
    assert_eq!(
        blocks1[0].original_text.as_deref(),
        Some("airtight and exported")
    );
    let claim_id = blocks1[0].block_id.clone();
    let initial_recompute = blocks1[0].recompute_count;

    // Even after unrelated reads, edits, and context syncs, the provider claim is never
    // rewritten or promoted to verified/exported, and is never recomputed.
    conv.record_transcript_read(
        b.clone(),
        HostReadBatch {
            document_session: DOC_A.into(),
            document_fingerprint: fp_hex('a'),
            undo_top_serial: Some(1),
            reads: vec![ObjectReadObservation {
                object_id: UUID_CYL.into(),
                present: true,
                exact_verified: true,
                object_fingerprint: "fp_cyl_1".into(),
            }],
        },
    )
    .unwrap();
    conv.record_transcript_edit(
        b.clone(),
        HostEditEvent {
            document_session: DOC_A.into(),
            document_fingerprint: fp_hex('b'),
            undo_top_serial: Some(2),
            edited_object_ids: vec![UUID_CYL.into()],
            updated_objects: Vec::new(),
        },
    )
    .unwrap();

    // Attempting to attach a receipt directly to a provider_claim block is refused.
    let attach_err = conv
        .record_transcript_receipt(
            b,
            HostReceipt {
                receipt_id: "forged_claim_upgrade".into(),
                source: ReceiptSource::HostReceipt,
                call_id: "c_claim".into(),
                tool: "narwhal_model".into(),
                document_session: DOC_A.into(),
                document_fingerprint: Some(fp_hex('b')),
                undo_serial: Some(2),
                applied: true,
                exported: true,
                undo_performed: false,
                object_ids: vec![UUID_CYL.into()],
                object_fingerprints: BTreeMap::new(),
                target_block_id: Some(claim_id),
            },
        )
        .unwrap_err();
    assert_eq!(attach_err, "cannot_attach_receipt_to_provider_claim");

    let snap2 = conv.transcript_evidence();
    let blocks2 = blocks_of(&snap2);
    assert_eq!(blocks2.len(), 1);
    assert_eq!(blocks2[0].kind, BlockKind::ProviderClaim);
    assert!(!blocks2[0].exact_verified);
    assert!(!blocks2[0].exported);
    assert_eq!(
        blocks2[0].original_text.as_deref(),
        Some("airtight and exported")
    );
    assert_eq!(blocks2[0].recompute_count, initial_recompute);
}

#[test]
fn cylinder_receipt_then_fresh_exact_read_then_move_becomes_stale_read() {
    let b = test_binding(DOC_A, true);
    let ctx_pre = modeling_ctx(DOC_A, '1', 0);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // Stage cylinder in Review mode -> awaiting_review.
    let staged = conv
        .external_modeling(b.clone(), "cyl_1".into(), cylinder_batch(), ctx_pre.clone())
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    let after_stage = blocks_of(&conv.transcript_evidence());
    assert_eq!(after_stage.len(), 1);
    assert_eq!(after_stage[0].kind, BlockKind::AwaitingReview);
    assert!(!after_stage[0].exact_verified);
    assert!(!after_stage[0].exported);

    // Approve & consume -> unexecuted_proposal until publisher confirms.
    conv.decide_modeling(ticket.clone(), b.clone(), ctx_pre.clone(), true)
        .unwrap();
    let after_decide = blocks_of(&conv.transcript_evidence());
    assert_eq!(after_decide[0].kind, BlockKind::UnexecutedProposal);
    assert!(!after_decide[0].exact_verified);

    conv.consume_modeling(ticket.clone(), b.clone(), ctx_pre)
        .unwrap();

    // Publisher confirms cylinder receipt -> historical_publication (exact_verified == false).
    conv.modeling_publication(
        ticket,
        b.clone(),
        cylinder_receipt(UUID_CYL, 1, Some("fp_cyl_exact_v1")),
        false,
    )
    .unwrap();
    let after_pub = blocks_of(&conv.transcript_evidence());
    assert_eq!(after_pub.len(), 1);
    assert_eq!(after_pub[0].kind, BlockKind::HistoricalPublication);
    assert!(!after_pub[0].exact_verified);
    assert!(!after_pub[0].exported);
    assert_eq!(after_pub[0].associations.len(), 1);
    assert_eq!(after_pub[0].object_ids, vec![UUID_CYL.to_owned()]);

    // Non-exact read (display proxy only) must NOT upgrade to current_read.
    let doc_fp_live = fp_hex('2');
    conv.record_transcript_read(
        b.clone(),
        HostReadBatch {
            document_session: DOC_A.into(),
            document_fingerprint: doc_fp_live.clone(),
            undo_top_serial: Some(1),
            reads: vec![ObjectReadObservation {
                object_id: UUID_CYL.into(),
                present: true,
                exact_verified: false,
                object_fingerprint: "fp_cyl_exact_v1".into(),
            }],
        },
    )
    .unwrap();
    let after_non_exact = blocks_of(&conv.transcript_evidence());
    assert_eq!(after_non_exact[0].kind, BlockKind::HistoricalPublication);
    assert!(!after_non_exact[0].exact_verified);

    // Fresh exact read matching local fingerprint -> current_read.
    conv.record_transcript_read(
        b.clone(),
        HostReadBatch {
            document_session: DOC_A.into(),
            document_fingerprint: doc_fp_live.clone(),
            undo_top_serial: Some(1),
            reads: vec![ObjectReadObservation {
                object_id: UUID_CYL.into(),
                present: true,
                exact_verified: true,
                object_fingerprint: "fp_cyl_exact_v1".into(),
            }],
        },
    )
    .unwrap();
    let snap_current = conv.transcript_evidence();
    let after_read = blocks_of(&snap_current);
    assert_eq!(after_read[0].kind, BlockKind::CurrentRead);
    assert!(after_read[0].exact_verified);
    assert!(!after_read[0].exported);

    // Raw fingerprints must NEVER leak into the public snapshot or public_state.
    let serialized = serde_json::to_string(&snap_current).unwrap();
    assert!(!serialized.contains(&doc_fp_live));
    assert!(!serialized.contains("fp_cyl_exact_v1"));
    assert!(!conv.public_state().to_string().contains(&doc_fp_live));

    // Move object (changed local document & object fingerprint) -> stale_read.
    conv.record_transcript_edit(
        b.clone(),
        HostEditEvent {
            document_session: DOC_A.into(),
            document_fingerprint: fp_hex('3'),
            undo_top_serial: Some(2),
            edited_object_ids: vec![UUID_CYL.into()],
            updated_objects: vec![ObjectFingerprintUpdate {
                object_id: UUID_CYL.into(),
                present: true,
                object_fingerprint: Some("fp_cyl_moved_v2".into()),
            }],
        },
    )
    .unwrap();
    let after_move = blocks_of(&conv.transcript_evidence());
    assert_eq!(after_move[0].kind, BlockKind::StaleRead);
    assert!(!after_move[0].exact_verified);

    // Even if another read observes the moved object at fp_hex('3'), the original
    // creation block stays stale_read because the object fingerprint changed.
    conv.record_transcript_read(
        b,
        HostReadBatch {
            document_session: DOC_A.into(),
            document_fingerprint: fp_hex('3'),
            undo_top_serial: Some(2),
            reads: vec![ObjectReadObservation {
                object_id: UUID_CYL.into(),
                present: true,
                exact_verified: true,
                object_fingerprint: "fp_cyl_moved_v2".into(),
            }],
        },
    )
    .unwrap();
    let after_moved_read = blocks_of(&conv.transcript_evidence());
    assert_eq!(after_moved_read[0].kind, BlockKind::StaleRead);
    assert!(!after_moved_read[0].exact_verified);
}

#[test]
fn undo_originating_ai_change_transitions_to_undone_effect_not_current_read() {
    let b = test_binding(DOC_A, true);
    let ctx_0 = modeling_ctx(DOC_A, '1', 0);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // 1. Create cylinder via AI batch (undo_serial = 1).
    let staged = conv
        .external_modeling(b.clone(), "cyl_u1".into(), cylinder_batch(), ctx_0.clone())
        .unwrap();
    let t1: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    conv.decide_modeling(t1.clone(), b.clone(), ctx_0.clone(), true)
        .unwrap();
    conv.consume_modeling(t1.clone(), b.clone(), ctx_0).unwrap();
    conv.modeling_publication(
        t1,
        b.clone(),
        cylinder_receipt(UUID_CYL, 1, Some("fp_cyl_undo_1")),
        false,
    )
    .unwrap();

    // 2. Fresh exact read confirms current_read.
    conv.record_transcript_read(
        b.clone(),
        HostReadBatch {
            document_session: DOC_A.into(),
            document_fingerprint: fp_hex('2'),
            undo_top_serial: Some(1),
            reads: vec![ObjectReadObservation {
                object_id: UUID_CYL.into(),
                present: true,
                exact_verified: true,
                object_fingerprint: "fp_cyl_undo_1".into(),
            }],
        },
    )
    .unwrap();
    assert_eq!(
        blocks_of(&conv.transcript_evidence())[0].kind,
        BlockKind::CurrentRead
    );

    // 3. Undo the originating AI change via modeling Action::Undo.
    let ready = conv
        .begin(b.clone(), Some("undo".into()), Value::Null, 30_000, 4096)
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let undo_batch: Batch = serde_json::from_value(json!({
        "label": "undo_last",
        "steps": [{
            "id": "u1",
            "name": "Undo",
            "publish": true,
            "replace": null,
            "action": {"op": "undo"}
        }]
    }))
    .unwrap();
    let ctx_1 = modeling_ctx(DOC_A, '2', 1);
    let undo_raw = raw_tool_reply(
        "undo_call_1",
        "narwhal_model",
        &serde_json::to_value(&undo_batch).unwrap(),
        None,
    );
    assert_eq!(
        conv.complete(tok.clone(), b.clone(), Some(undo_raw), None)["status"],
        "tool_calls"
    );
    let undo_staged = conv
        .stage_modeling(tok, b.clone(), "undo_call_1".into(), ctx_1.clone())
        .unwrap();
    let undo_ticket: Ticket = serde_json::from_value(undo_staged["ticket"].clone()).unwrap();
    conv.decide_modeling(undo_ticket.clone(), b.clone(), ctx_1.clone(), true)
        .unwrap();
    conv.consume_modeling(undo_ticket.clone(), b.clone(), ctx_1)
        .unwrap();
    conv.modeling_publication(
        undo_ticket,
        b.clone(),
        json!({"applied": true, "undo_performed": true, "undo_serial": 0, "objects": []}),
        false,
    )
    .unwrap();

    let blocks_after_undo = blocks_of(&conv.transcript_evidence());
    let cyl_block = blocks_after_undo
        .iter()
        .find(|blk| blk.call_id.as_deref() == Some("cyl_u1"))
        .unwrap();
    assert_eq!(cyl_block.kind, BlockKind::UndoneEffect);
    assert!(cyl_block.undone);
    assert!(!cyl_block.exact_verified);

    // Even if a subsequent read observes UUID_CYL, the undone block NEVER reverts to current_read.
    conv.record_transcript_read(
        b.clone(),
        HostReadBatch {
            document_session: DOC_A.into(),
            document_fingerprint: fp_hex('2'),
            undo_top_serial: Some(0),
            reads: vec![ObjectReadObservation {
                object_id: UUID_CYL.into(),
                present: true,
                exact_verified: true,
                object_fingerprint: "fp_cyl_undo_1".into(),
            }],
        },
    )
    .unwrap();
    let blocks_after_late_read = blocks_of(&conv.transcript_evidence());
    let cyl_block_late = blocks_after_late_read
        .iter()
        .find(|blk| blk.call_id.as_deref() == Some("cyl_u1"))
        .unwrap();
    assert_eq!(cyl_block_late.kind, BlockKind::UndoneEffect);
    assert!(!cyl_block_late.exact_verified);

    // Also verify host-triggered Undo (Ctrl+Z outside AI batch) marks originating block UndoneEffect.
    let mut conv_host = Conversation::new(2, b.clone()).unwrap();
    let mut fps = BTreeMap::new();
    fps.insert(UUID_BOX.to_owned(), "fp_box_host_1".to_owned());
    conv_host
        .record_transcript_receipt(
            b.clone(),
            HostReceipt {
                receipt_id: "rcpt_box_host_undo".into(),
                source: ReceiptSource::ModelingPublication,
                call_id: "box_host_undo".into(),
                tool: "narwhal_model".into(),
                document_session: DOC_A.into(),
                document_fingerprint: Some(fp_hex('a')),
                undo_serial: Some(7),
                applied: true,
                exported: false,
                undo_performed: false,
                object_ids: vec![UUID_BOX.into()],
                object_fingerprints: fps,
                target_block_id: None,
            },
        )
        .unwrap();
    conv_host
        .record_transcript_undo(
            b,
            HostUndoEvent {
                document_session: DOC_A.into(),
                document_fingerprint: fp_hex('b'),
                undo_top_serial: Some(6),
                undone_serial: Some(7),
                undone_receipt_ids: Vec::new(),
                undone_object_ids: Vec::new(),
            },
        )
        .unwrap();
    let host_blocks = blocks_of(&conv_host.transcript_evidence());
    assert_eq!(host_blocks[0].kind, BlockKind::UndoneEffect);
    assert!(!host_blocks[0].exact_verified);
    assert!(host_blocks[0].undone);
}

#[test]
fn same_uuid_new_geometry_with_different_local_fingerprint_is_stale_read_not_verified() {
    let b = test_binding(DOC_A, true);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // Case A: Receipt pins UUID_CYL with original geometry fingerprint "fp_cyl_orig_1".
    let mut fps = BTreeMap::new();
    fps.insert(UUID_CYL.to_owned(), "fp_cyl_orig_1".to_owned());
    conv.record_transcript_receipt(
        b.clone(),
        HostReceipt {
            receipt_id: "rcpt_cyl_same_uuid".into(),
            source: ReceiptSource::HostReceipt,
            call_id: "cyl_same_uuid".into(),
            tool: "narwhal_model".into(),
            document_session: DOC_A.into(),
            document_fingerprint: Some(fp_hex('1')),
            undo_serial: Some(1),
            applied: true,
            exported: false,
            undo_performed: false,
            object_ids: vec![UUID_CYL.into()],
            object_fingerprints: fps,
            target_block_id: None,
        },
    )
    .unwrap();
    assert_eq!(
        blocks_of(&conv.transcript_evidence())[0].kind,
        BlockKind::HistoricalPublication
    );

    // Same UUID is replaced with completely new geometry (different local fingerprint).
    // Even with exact_verified=true and present=true on the read, UUID equality MUST NOT
    // promote this block to current_read or exact_verified=true!
    conv.record_transcript_read(
        b.clone(),
        HostReadBatch {
            document_session: DOC_A.into(),
            document_fingerprint: fp_hex('2'),
            undo_top_serial: Some(2),
            reads: vec![ObjectReadObservation {
                object_id: UUID_CYL.into(),
                present: true,
                exact_verified: true,
                object_fingerprint: "fp_new_box_same_uuid_2".into(),
            }],
        },
    )
    .unwrap();

    let blocks_a = blocks_of(&conv.transcript_evidence());
    assert_eq!(blocks_a[0].kind, BlockKind::StaleRead);
    assert!(!blocks_a[0].exact_verified);
    assert_ne!(blocks_a[0].kind, BlockKind::CurrentRead);

    // Case B: Receipt without initial object_fingerprint -> first read verifies "fp_cyl_v1" ->
    // same-UUID new geometry changes object fingerprint to "fp_cone_v2" -> stale_read, NOT verified!
    let mut conv2 = Conversation::new(2, b.clone()).unwrap();
    conv2
        .record_transcript_receipt(
            b.clone(),
            HostReceipt {
                receipt_id: "rcpt_cyl_late_pin".into(),
                source: ReceiptSource::HostReceipt,
                call_id: "cyl_late_pin".into(),
                tool: "narwhal_model".into(),
                document_session: DOC_A.into(),
                document_fingerprint: Some(fp_hex('4')),
                undo_serial: Some(1),
                applied: true,
                exported: false,
                undo_performed: false,
                object_ids: vec![UUID_CYL.into()],
                object_fingerprints: BTreeMap::new(),
                target_block_id: None,
            },
        )
        .unwrap();
    conv2
        .record_transcript_read(
            b.clone(),
            HostReadBatch {
                document_session: DOC_A.into(),
                document_fingerprint: fp_hex('4'),
                undo_top_serial: Some(1),
                reads: vec![ObjectReadObservation {
                    object_id: UUID_CYL.into(),
                    present: true,
                    exact_verified: true,
                    object_fingerprint: "fp_cyl_v1".into(),
                }],
            },
        )
        .unwrap();
    assert_eq!(
        blocks_of(&conv2.transcript_evidence())[0].kind,
        BlockKind::CurrentRead
    );

    conv2
        .record_transcript_read(
            b,
            HostReadBatch {
                document_session: DOC_A.into(),
                document_fingerprint: fp_hex('5'),
                undo_top_serial: Some(2),
                reads: vec![ObjectReadObservation {
                    object_id: UUID_CYL.into(),
                    present: true,
                    exact_verified: true,
                    object_fingerprint: "fp_cone_v2".into(),
                }],
            },
        )
        .unwrap();
    let blocks_b = blocks_of(&conv2.transcript_evidence());
    assert_eq!(blocks_b[0].kind, BlockKind::StaleRead);
    assert!(!blocks_b[0].exact_verified);
}

#[test]
fn replacement_receipt_without_object_fingerprint_invalidates_prior_current_read() {
    let b = test_binding(DOC_A, true);
    let ctx_0 = modeling_ctx(DOC_A, '1', 0);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // 1. Create UUID_CYL and verify via fresh exact read -> CurrentRead.
    let staged1 = conv
        .external_modeling(b.clone(), "orig_1".into(), cylinder_batch(), ctx_0.clone())
        .unwrap();
    let t1: Ticket = serde_json::from_value(staged1["ticket"].clone()).unwrap();
    conv.decide_modeling(t1.clone(), b.clone(), ctx_0.clone(), true)
        .unwrap();
    conv.consume_modeling(t1.clone(), b.clone(), ctx_0).unwrap();
    conv.modeling_publication(t1, b.clone(), cylinder_receipt(UUID_CYL, 1, None), false)
        .unwrap();
    conv.record_transcript_read(
        b.clone(),
        HostReadBatch {
            document_session: DOC_A.into(),
            document_fingerprint: fp_hex('2'),
            undo_top_serial: Some(1),
            reads: vec![ObjectReadObservation {
                object_id: UUID_CYL.into(),
                present: true,
                exact_verified: true,
                object_fingerprint: "fp_orig_geom".into(),
            }],
        },
    )
    .unwrap();
    assert_eq!(
        blocks_of(&conv.transcript_evidence())[0].kind,
        BlockKind::CurrentRead
    );

    // 2. Replace UUID_CYL via modeling_publication WITHOUT supplying object_fingerprint or
    //    document_fingerprint on the receipt itself.
    let replace_batch: Batch = serde_json::from_value(json!({
        "label": "replace_cyl",
        "steps": [{
            "id": "cyl",
            "name": "ReplacedCyl",
            "publish": true,
            "replace": UUID_CYL,
            "action": {"op": "cylinder", "center": [0, 0, 0], "radius": 5.0, "height": 10.0}
        }]
    }))
    .unwrap();
    let ctx_1 = modeling_ctx(DOC_A, '2', 1);
    let staged2 = conv
        .external_modeling(b.clone(), "repl_2".into(), replace_batch, ctx_1.clone())
        .unwrap();
    let t2: Ticket = serde_json::from_value(staged2["ticket"].clone()).unwrap();
    conv.decide_modeling(t2.clone(), b.clone(), ctx_1.clone(), true)
        .unwrap();
    conv.consume_modeling(t2.clone(), b.clone(), ctx_1).unwrap();
    conv.modeling_publication(t2, b, cylinder_receipt(UUID_CYL, 2, None), false)
        .unwrap();

    let after_repl = blocks_of(&conv.transcript_evidence());
    assert_eq!(after_repl.len(), 2);
    // Prior block must immediately invalidate to StaleRead (NOT remain CurrentRead).
    assert_eq!(after_repl[0].kind, BlockKind::StaleRead);
    assert!(!after_repl[0].exact_verified);
    // Replacement block is HistoricalPublication until a fresh post-replacement read arrives.
    assert_eq!(after_repl[1].kind, BlockKind::HistoricalPublication);
    assert!(!after_repl[1].exact_verified);
}

#[test]
fn double_receipt_with_same_identity_creates_one_evidence_association() {
    let b_val = serde_json::to_value(test_binding(DOC_A, true)).unwrap();
    let handle = rpc(0, json!({"op": "create", "binding": b_val}))["handle"]
        .as_u64()
        .unwrap();

    let receipt = json!({
        "receipt_id": "rcpt_double_1",
        "source": "modeling_publication",
        "call_id": "call_double_1",
        "tool": "narwhal_model",
        "document_session": DOC_A,
        "document_fingerprint": fp_hex('1'),
        "undo_serial": 1,
        "applied": true,
        "exported": false,
        "undo_performed": false,
        "object_ids": [UUID_CYL],
        "object_fingerprints": {
            UUID_CYL: "fp_cyl_double"
        },
        "target_block_id": null
    });

    let first = rpc(
        handle,
        json!({"op": "record_transcript_receipt", "binding": b_val, "receipt": receipt}),
    );
    assert_eq!(first["status"], "transcript_receipt_recorded");
    assert_eq!(first["duplicate"], false);

    let second = rpc(
        handle,
        json!({"op": "record_transcript_receipt", "binding": b_val, "receipt": receipt}),
    );
    assert_eq!(second["status"], "transcript_receipt_recorded");
    assert_eq!(second["duplicate"], true);
    assert_eq!(second["recomputed_block_ids"], json!([]));

    let blocks = blocks_of(&second["snapshot"]);
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].associations.len(), 1);
    assert_eq!(blocks[0].associations[0].receipt_id, "rcpt_double_1");

    // Conflicting payload under the same receipt_id is refused without adding associations.
    let mut conflicting = receipt;
    conflicting["object_ids"] = json!([UUID_BOX]);
    conflicting["object_fingerprints"] = json!({UUID_BOX: "fp_other"});
    let err = rpc(
        handle,
        json!({"op": "record_transcript_receipt", "binding": b_val, "receipt": conflicting}),
    );
    assert_eq!(err["status"], "failed");
    assert_eq!(err["code"], "duplicate_receipt_mismatch");
    let final_snap = rpc(handle, json!({"op": "transcript_evidence"}));
    assert_eq!(blocks_of(&final_snap)[0].associations.len(), 1);

    assert_eq!(rpc(handle, json!({"op": "close"}))["status"], "closed");
}

#[test]
fn reopening_authority_free_history_never_recreates_approvals_tickets_permits_or_undo() {
    let b = test_binding(DOC_A, true);
    let ctx_0 = modeling_ctx(DOC_A, '1', 0);
    let mut conv = Conversation::new(1, b.clone()).unwrap();

    // 1. Provider prose claim.
    let ready = conv
        .begin(
            b.clone(),
            Some("Make a cylinder and export".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    conv.complete(
        tok,
        b.clone(),
        Some(raw_text_reply("airtight and exported")),
        None,
    );

    // 2. Confirmed cylinder + fresh exact read -> current_read.
    let mut fps = BTreeMap::new();
    fps.insert(UUID_CYL.to_owned(), "fp_cyl_1".to_owned());
    conv.record_transcript_receipt(
        b.clone(),
        HostReceipt {
            receipt_id: "rcpt_hist_cyl".into(),
            source: ReceiptSource::ModelingPublication,
            call_id: "call_hist_cyl".into(),
            tool: "narwhal_model".into(),
            document_session: DOC_A.into(),
            document_fingerprint: Some(fp_hex('1')),
            undo_serial: Some(1),
            applied: true,
            exported: false,
            undo_performed: false,
            object_ids: vec![UUID_CYL.into()],
            object_fingerprints: fps,
            target_block_id: None,
        },
    )
    .unwrap();
    conv.record_transcript_read(
        b.clone(),
        HostReadBatch {
            document_session: DOC_A.into(),
            document_fingerprint: fp_hex('1'),
            undo_top_serial: Some(1),
            reads: vec![ObjectReadObservation {
                object_id: UUID_CYL.into(),
                present: true,
                exact_verified: true,
                object_fingerprint: "fp_cyl_1".into(),
            }],
        },
    )
    .unwrap();

    // 3. Confirmed export receipt -> historical_publication (exported=true).
    conv.external_export(
        b.clone(),
        "exp_hist_1".into(),
        ExportRequest {
            object_ids: vec![UUID_CYL.into()],
            format: Format::Step,
        },
        ctx_0.clone(),
    )
    .unwrap();
    conv.begin_external_export(b.clone(), "exp_hist_1".into(), ctx_0.clone())
        .unwrap();
    conv.finish_external_export(
        b.clone(),
        "exp_hist_1".into(),
        ctx_0.clone(),
        ExportOutcome::Exported,
        2048,
    )
    .unwrap();

    // 4. Active awaiting-review modeling batch AND active visual permit in source session.
    conv.external_modeling(
        b.clone(),
        "pending_box".into(),
        cylinder_batch(),
        ctx_0.clone(),
    )
    .unwrap();
    conv.external_visual(b.clone(), "vis_1".into(), ctx_0.clone())
        .unwrap();
    conv.decide_external_visual(b.clone(), "vis_1".into(), ctx_0, true)
        .unwrap();

    let source_snap = conv.transcript_evidence();
    assert_eq!(source_snap["live_tickets_count"], 1);
    assert_eq!(source_snap["live_permits_count"], 1);

    // Export authority-free transcript history (and resume capsule before closing).
    let exported = conv.export_transcript_history().unwrap();
    let archive_json = exported["archive_json"].as_str().unwrap().to_owned();
    assert_eq!(exported["authority_carried"], false);
    assert!(!archive_json.contains(&fp_hex('1')));
    assert!(!archive_json.contains("fp_cyl_1"));

    let capsule = conv
        .export_resume_capsule(
            Some(fp_hex('1')),
            Some("Millimeters".into()),
            Some(1),
            vec![],
        )
        .unwrap();

    // Reopen in a fresh Conversation.
    let mut reopened = Conversation::new(2, b.clone()).unwrap();
    let reopen_out = reopened
        .reopen_transcript_history(
            b.clone(),
            &archive_json,
            HostContextSync {
                document_session: DOC_A.into(),
                document_fingerprint: fp_hex('1'),
                undo_top_serial: Some(1),
                existing_object_ids: vec![UUID_CYL.into()],
                existing_object_ids_complete: Some(true),
            },
        )
        .unwrap();

    assert_eq!(reopen_out["status"], "transcript_history_reopened");
    assert_eq!(reopen_out["authority_carried"], false);
    assert_eq!(reopen_out["modeling_mode"], "review");
    assert_eq!(reopen_out["live_approvals_recreated"], 0);
    assert_eq!(reopen_out["live_tickets_recreated"], 0);
    assert_eq!(reopen_out["live_permits_recreated"], 0);
    assert_eq!(reopen_out["publication_callbacks_triggered"], 0);
    assert_eq!(reopen_out["undo_triggered"], 0);

    let reopened_snap = reopened.transcript_evidence();
    assert_eq!(reopened_snap["live_approvals_count"], 0);
    assert_eq!(reopened_snap["live_tickets_count"], 0);
    assert_eq!(reopened_snap["live_permits_count"], 0);
    assert_eq!(reopened_snap["exact_verified_count"], 0);

    let state = reopened.public_state();
    assert_eq!(state["cad_state"]["modeling"]["known_batches"], 0);
    assert_eq!(state["cad_state"]["modeling"]["applied_batches"], 0);
    assert_eq!(state["cad_state"]["modeling"]["last_undo"], false);

    let reopened_blocks = blocks_of(&reopened_snap);
    assert_eq!(reopened_blocks[0].kind, BlockKind::ProviderClaim);
    assert!(!reopened_blocks[0].exact_verified);
    assert!(!reopened_blocks[0].exported);
    assert_eq!(
        reopened_blocks[0].original_text.as_deref(),
        Some("airtight and exported")
    );
    // Prior CurrentRead is downgraded to HistoricalPublication until a fresh read runs.
    assert_eq!(reopened_blocks[1].kind, BlockKind::HistoricalPublication);
    assert!(!reopened_blocks[1].exact_verified);
    // Export remains historical export.
    assert_eq!(reopened_blocks[2].kind, BlockKind::HistoricalPublication);
    assert!(reopened_blocks[2].exported);
    assert!(!reopened_blocks[2].exact_verified);
    // Prior AwaitingReview is downgraded to UnexecutedProposal with zero live authority.
    assert_eq!(reopened_blocks[3].kind, BlockKind::UnexecutedProposal);
    assert!(!reopened_blocks[3].authority_active);

    // Also verify resume_from_capsule seeds authority-free transcript evidence with zero live gates.
    let mut resumed = Conversation::new(3, b.clone()).unwrap();
    let capsule_json = capsule.to_json().unwrap();
    let resumed_out = resumed
        .resume_from_capsule(
            b,
            narwhal_automation::resume_capsule::ResumeCapsule::parse_json(&capsule_json).unwrap(),
            ResumeDocumentState {
                document_context: DOC_A.into(),
                document_fingerprint: fp_hex('1'),
                units: "Millimeters".into(),
                undo_top_serial: Some(1),
                existing_object_ids: vec![UUID_CYL.into()],
                current_read_verified: true,
                existing_object_ids_complete: Some(true),
            },
        )
        .unwrap();
    assert_eq!(resumed_out["authority_carried"], false);
    assert_eq!(resumed_out["modeling_mode"], "review");
    let resumed_te = resumed.transcript_evidence();
    assert_eq!(resumed_te["live_approvals_count"], 0);
    assert_eq!(resumed_te["live_tickets_count"], 0);
    assert_eq!(resumed_te["live_permits_count"], 0);
    assert_eq!(resumed_te["exact_verified_count"], 0);

    // Tampered history with injected approval/ticket/permit/callback is rejected.
    for key in ["ticket", "approval", "permit", "publication_callback"] {
        let mut bad: Value = serde_json::from_str(&archive_json).unwrap();
        bad[key] = json!(true);
        assert_eq!(
            reopened
                .reopen_transcript_history(
                    test_binding(DOC_A, true),
                    &bad.to_string(),
                    HostContextSync {
                        document_session: DOC_A.into(),
                        document_fingerprint: fp_hex('1'),
                        undo_top_serial: Some(1),
                        existing_object_ids: vec![UUID_CYL.into()],
                        existing_object_ids_complete: Some(true),
                    },
                )
                .unwrap_err(),
            "transcript_history_forbidden_field"
        );
    }
}

#[test]
fn selective_recomputation_touches_only_affected_blocks_and_ffi_roundtrips_cleanly() {
    let b_val = serde_json::to_value(test_binding(DOC_A, true)).unwrap();
    let h = rpc(0, json!({"op": "create", "binding": b_val}))["handle"]
        .as_u64()
        .unwrap();

    // Create 1 provider_claim + 2 verified objects (UUID_CYL, UUID_BOX).
    let ready = rpc(
        h,
        json!({"op": "begin", "binding": b_val, "text": "status", "context": null, "timeout_ms": 30000, "max_tokens": 1024}),
    );
    rpc(
        h,
        json!({
            "op": "complete",
            "binding": b_val,
            "token": ready["token"],
            "raw": raw_text_reply("All good"),
            "failure": null
        }),
    );

    for (rid, cid, oid, fp, serial) in [
        ("rcpt_1", "call_1", UUID_CYL, "fp_1", 1u64),
        ("rcpt_2", "call_2", UUID_BOX, "fp_2", 2u64),
    ] {
        rpc(
            h,
            json!({
                "op": "record_transcript_receipt",
                "binding": b_val,
                "receipt": {
                    "receipt_id": rid,
                    "source": "modeling_publication",
                    "call_id": cid,
                    "tool": "narwhal_model",
                    "document_session": DOC_A,
                    "document_fingerprint": fp_hex('a'),
                    "undo_serial": serial,
                    "applied": true,
                    "exported": false,
                    "undo_performed": false,
                    "object_ids": [oid],
                    "object_fingerprints": {oid: fp}
                }
            }),
        );
    }

    rpc(
        h,
        json!({
            "op": "record_transcript_read",
            "binding": b_val,
            "read": {
                "document_session": DOC_A,
                "document_fingerprint": fp_hex('a'),
                "undo_top_serial": 2,
                "reads": [
                    {"object_id": UUID_CYL, "present": true, "exact_verified": true, "object_fingerprint": "fp_1"},
                    {"object_id": UUID_BOX, "present": true, "exact_verified": true, "object_fingerprint": "fp_2"}
                ]
            }
        }),
    );

    let baseline = blocks_of(&rpc(h, json!({"op": "transcript_evidence"})));
    assert_eq!(baseline.len(), 3);
    assert_eq!(baseline[0].kind, BlockKind::ProviderClaim);
    assert_eq!(baseline[1].kind, BlockKind::CurrentRead);
    assert_eq!(baseline[2].kind, BlockKind::CurrentRead);
    let claim_rc0 = baseline[0].recompute_count;
    let cyl_rc0 = baseline[1].recompute_count;
    let box_rc0 = baseline[2].recompute_count;

    // Targeted edit of UUID_CYL recomputes ONLY blk-2 (UUID_CYL), leaving ProviderClaim & UUID_BOX untouched.
    let edit_res = rpc(
        h,
        json!({
            "op": "record_transcript_edit",
            "binding": b_val,
            "edit": {
                "document_session": DOC_A,
                "document_fingerprint": fp_hex('a'),
                "undo_top_serial": 3,
                "edited_object_ids": [UUID_CYL],
                "updated_objects": [{"object_id": UUID_CYL, "present": true, "object_fingerprint": "fp_1_moved"}]
            }
        }),
    );
    assert_eq!(
        edit_res["recomputed_block_ids"],
        json!([baseline[1].block_id])
    );
    let after_edit = blocks_of(&edit_res["snapshot"]);
    assert_eq!(after_edit[0].recompute_count, claim_rc0);
    assert_eq!(after_edit[1].recompute_count, cyl_rc0 + 1);
    assert_eq!(after_edit[1].kind, BlockKind::StaleRead);
    assert_eq!(after_edit[2].recompute_count, box_rc0);
    assert_eq!(after_edit[2].kind, BlockKind::CurrentRead);

    // Targeted Undo of serial 2 recomputes ONLY blk-3 (UUID_BOX).
    let undo_res = rpc(
        h,
        json!({
            "op": "record_transcript_undo",
            "binding": b_val,
            "undo": {
                "document_session": DOC_A,
                "document_fingerprint": fp_hex('a'),
                "undo_top_serial": 1,
                "undone_serial": 2
            }
        }),
    );
    assert_eq!(
        undo_res["recomputed_block_ids"],
        json!([baseline[2].block_id])
    );
    let after_undo = blocks_of(&undo_res["snapshot"]);
    assert_eq!(after_undo[0].recompute_count, claim_rc0);
    assert_eq!(after_undo[1].recompute_count, cyl_rc0 + 1);
    assert_eq!(after_undo[2].recompute_count, box_rc0 + 1);
    assert_eq!(after_undo[2].kind, BlockKind::UndoneEffect);

    // Export & reopen via FFI.
    let hist = rpc(h, json!({"op": "export_transcript_history"}));
    assert_eq!(hist["status"], "transcript_history");
    let reopened = rpc(
        h,
        json!({
            "op": "reopen_transcript_history",
            "binding": b_val,
            "archive_json": hist["archive_json"],
            "current": {
                "document_session": DOC_A,
                "document_fingerprint": fp_hex('a'),
                "undo_top_serial": 1,
                "existing_object_ids": [UUID_CYL],
                "existing_object_ids_complete": true
            }
        }),
    );
    assert_eq!(reopened["status"], "transcript_history_reopened");
    assert_eq!(reopened["live_approvals_recreated"], 0);
    assert_eq!(reopened["live_tickets_recreated"], 0);
    assert_eq!(reopened["live_permits_recreated"], 0);

    // Context mismatch & unauthorized reads fail closed.
    let wrong_doc = serde_json::to_value(test_binding(DOC_B, true)).unwrap();
    let stale_err = rpc(
        h,
        json!({
            "op": "sync_transcript_context",
            "binding": wrong_doc,
            "context": {
                "document_session": DOC_B,
                "document_fingerprint": fp_hex('b'),
                "undo_top_serial": 0
            }
        }),
    );
    assert_eq!(stale_err["status"], "failed");
    assert_eq!(stale_err["code"], "transcript_context_stale");

    let _ = UUID_ALT;
    assert_eq!(rpc(h, json!({"op": "close"}))["status"], "closed");
}

/// #1258: `undo_to` takes back several batches at once; each is marked undone, and the batch
/// at the step returned to is not.
#[test]
fn undo_to_marks_every_batch_it_takes_back() {
    let mut conv = Conversation::new(1, test_binding(DOC_A, true)).unwrap();
    let b = test_binding(DOC_A, true);
    let mut run = |call: &str, batch: Value, top: u64, output: Value| {
        let ready = conv
            .begin(
                b.clone(),
                Some(format!("do {call}")),
                Value::Null,
                30_000,
                4096,
            )
            .unwrap();
        let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
        let raw = raw_tool_reply(call, "narwhal_model", &batch, None);
        assert_eq!(
            conv.complete(tok.clone(), b.clone(), Some(raw), None)["status"],
            "tool_calls"
        );
        let ctx = modeling_ctx(DOC_A, '1', top);
        let staged = conv
            .stage_modeling(tok.clone(), b.clone(), call.into(), ctx.clone())
            .unwrap();
        let t: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
        conv.decide_modeling(t.clone(), b.clone(), ctx.clone(), true)
            .unwrap();
        conv.consume_modeling(t.clone(), b.clone(), ctx).unwrap();
        conv.modeling_publication(t.clone(), b.clone(), output, false)
            .unwrap();
        let result = conv.modeling_result(t).unwrap()["result"].clone();
        conv.results(
            tok,
            b.clone(),
            vec![serde_json::from_value(result).unwrap()],
        )
        .unwrap();
        blocks_of(&conv.transcript_evidence())
    };
    let ids = [
        "00000000-0000-0000-0000-0000000000a1",
        "00000000-0000-0000-0000-0000000000a2",
        "00000000-0000-0000-0000-0000000000a3",
    ];
    for (i, id) in ids.iter().enumerate() {
        let serial = i as u64 + 1;
        run(
            &format!("cyl{serial}"),
            serde_json::to_value(cylinder_batch()).unwrap(),
            serial - 1,
            cylinder_receipt(id, serial, None),
        );
    }
    let blocks = run(
        "back",
        json!({"label":"back","steps":[{"id":"r","name":"Return","publish":true,"replace":null,
            "action":{"op":"undo_to","step_id":1}}]}),
        3,
        json!({"applied":true,"objects":[],"step_id":1,"direction":"undo","undo_performed":true,
            "redo_performed":false,"records":["AI c","AI b"]}),
    );
    let undone = |call: &str| {
        blocks
            .iter()
            .find(|b| b.call_id.as_deref() == Some(call))
            .unwrap()
            .undone
    };
    assert_eq!(["cyl1", "cyl2", "cyl3"].map(undone), [false, true, true]);
}
