//! Wave 30 — Read-only object reconciliation report for stale resume capsules:
//! categorizes present, missing, changed, and unverifiable retained objects and
//! historical receipts against explicitly authorized current reads while
//! preserving `validate_for_resume` refusal and carrying zero authority.

use narwhal_automation::catalog;
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::modeling;
use narwhal_automation::narwhal_workflow_json;
use narwhal_automation::plan::Plan;
use narwhal_automation::provider::{Provider, ToolCall, ToolResult};
use narwhal_automation::resume_capsule::{
    CommittedObject, DocumentAnchor, MAX_CAPSULE_BYTES, MAX_EXISTING_OBJECTS, ReceiptProvenance,
    ReceiptSource, ResumeCapsule, ResumeDocumentState, SCHEMA as CAPSULE_SCHEMA, UnresolvedItem,
    UnresolvedKind, VERSION as CAPSULE_VERSION,
};
use narwhal_automation::resume_reconciliation::{
    CurrentObjectObservation, ObservedGeometry, PriorObjectBaseline, ReconciliationCategory,
    ResumeReconciliationReport, SCHEMA as REPORT_SCHEMA, VERSION as REPORT_VERSION, reconcile,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const UUID_A: &str = "00000000-0000-0000-0000-00000000000a";
const UUID_B: &str = "00000000-0000-0000-0000-00000000000b";
const UUID_C: &str = "00000000-0000-0000-0000-00000000000c";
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

fn fp(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn box_geometry(max_x: f64, max_y: f64, max_z: f64) -> ObservedGeometry {
    let mut face_types = BTreeMap::new();
    face_types.insert("plane".into(), 6);
    ObservedGeometry {
        geometry_type: Some("Brep".into()),
        bounds: Some([[0.0, 0.0, 0.0], [max_x, max_y, max_z]]),
        solid: Some(true),
        airtight: Some(true),
        volume: Some(max_x * max_y * max_z),
        face_types: Some(face_types),
        recipe_kind: Some("box".into()),
    }
}

fn sample_capsule_two_objects_and_export() -> ResumeCapsule {
    ResumeCapsule {
        schema: CAPSULE_SCHEMA.into(),
        version: CAPSULE_VERSION,
        document: DocumentAnchor {
            document_context: DOC_A.into(),
            document_fingerprint: Some(fp('a')),
            units: Some("Millimeters".into()),
            undo_top_serial: Some(4),
        },
        user_intent: vec!["Build bracket and mounting plate, then export STEP".into()],
        omitted_intents: 0,
        committed_objects: vec![
            CommittedObject {
                object_id: UUID_A.into(),
                call_id: "call_model_1".into(),
                step_id: Some("plate".into()),
                operation: "narwhal_model".into(),
                undo_serial: Some(2),
            },
            CommittedObject {
                object_id: UUID_B.into(),
                call_id: "call_model_2".into(),
                step_id: Some("bracket".into()),
                operation: "narwhal_model".into(),
                undo_serial: Some(4),
            },
        ],
        receipts: vec![
            ReceiptProvenance {
                call_id: "call_model_1".into(),
                tool: "narwhal_model".into(),
                source: ReceiptSource::ModelingPublication,
                applied: true,
                undo_performed: false,
                undo_serial: Some(2),
                object_ids: vec![UUID_A.into()],
                confirmed: true,
            },
            ReceiptProvenance {
                call_id: "call_model_2".into(),
                tool: "narwhal_model".into(),
                source: ReceiptSource::ModelingPublication,
                applied: true,
                undo_performed: false,
                undo_serial: Some(4),
                object_ids: vec![UUID_B.into()],
                confirmed: true,
            },
            ReceiptProvenance {
                call_id: "call_export_1".into(),
                tool: "narwhal_export".into(),
                source: ReceiptSource::LocalExport,
                applied: true,
                undo_performed: false,
                undo_serial: None,
                object_ids: vec![UUID_A.into(), UUID_B.into()],
                confirmed: true,
            },
        ],
        unresolved_work: vec![UnresolvedItem {
            kind: UnresolvedKind::UserFollowUp,
            summary: "Add fillets after inspecting bracket".into(),
            related_call_id: None,
        }],
        spent_call_ids: vec![
            "call_export_1".into(),
            "call_model_1".into(),
            "call_model_2".into(),
        ],
        authority_carried: false,
        requires_current_reads: true,
        requires_fresh_authority: true,
    }
}

fn stale_doc_state(existing_ids: Vec<&str>) -> ResumeDocumentState {
    ResumeDocumentState {
        document_context: DOC_A.into(),
        document_fingerprint: fp('b'),
        units: "Millimeters".into(),
        undo_top_serial: Some(5),
        existing_object_ids: existing_ids.into_iter().map(str::to_owned).collect(),
        current_read_verified: true,
        existing_object_ids_complete: Some(true),
    }
}

fn obs_missing(id: &str) -> CurrentObjectObservation {
    CurrentObjectObservation {
        object_id: id.into(),
        available: false,
        present_in_document: None,
        unavailable_reason: None,
        name: None,
        layer_id: None,
        visible: None,
        geometry: None,
    }
}

fn obs_present(
    id: &str,
    name: Option<&str>,
    geometry: Option<ObservedGeometry>,
) -> CurrentObjectObservation {
    CurrentObjectObservation {
        object_id: id.into(),
        available: true,
        present_in_document: None,
        unavailable_reason: None,
        name: name.map(str::to_owned),
        layer_id: None,
        visible: Some(true),
        geometry,
    }
}

fn ffi_rpc(handle: u64, value: Value) -> Value {
    let raw = serde_json::to_vec(&value).unwrap();
    let mut out = vec![0u8; 524_288];
    let size = unsafe {
        narwhal_workflow_json(handle, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    };
    assert!(size > 0 && (size as usize) <= out.len());
    serde_json::from_slice(&out[..size as usize]).unwrap()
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

#[test]
fn stale_capsule_delete_and_rename_without_baseline_marks_missing_and_unverifiable() {
    let capsule = sample_capsule_two_objects_and_export();
    let current = stale_doc_state(vec![UUID_B]);

    // Existing validate_for_resume refusal is preserved verbatim.
    assert_eq!(
        capsule.validate_for_resume(&current),
        Err("resume_document_changed")
    );

    let observations = vec![
        obs_missing(UUID_A),
        obs_present(
            UUID_B,
            Some("Bracket_Renamed"),
            Some(box_geometry(10.0, 20.0, 30.0)),
        ),
    ];

    // No prior baseline was recorded in ResumeCapsule v1 -> present object MUST be unverifiable.
    let report = reconcile(&capsule, &current, &observations, &[], None).unwrap();
    assert_eq!(report.schema, REPORT_SCHEMA);
    assert_eq!(report.version, REPORT_VERSION);
    assert!(report.read_only);
    assert!(!report.resumed);
    assert!(report.stale);
    assert!(report.resume_refusal_preserved);
    assert_eq!(
        report.resume_refusal_code.as_deref(),
        Some("resume_document_changed")
    );
    assert!(!report.authority_carried);
    assert!(!report.live_tickets_granted);
    assert!(!report.build_authority_granted);
    assert!(!report.image_consent_granted);
    assert!(!report.export_consent_granted);
    assert!(!report.edits_replayed);
    assert!(report.requires_fresh_plan_and_authority);

    assert_eq!(report.summary.total_committed_objects, 2);
    assert_eq!(report.summary.missing, 1);
    assert_eq!(report.summary.unverifiable, 1);
    assert_eq!(report.summary.present, 0);
    assert_eq!(report.summary.changed, 0);
    assert!(!report.summary.read_budget_truncated);

    // Object A deleted -> Missing.
    let entry_a = &report.objects[0];
    assert_eq!(entry_a.object_id, UUID_A);
    assert_eq!(entry_a.category, ReconciliationCategory::Missing);
    assert_eq!(entry_a.present_in_document, Some(false));
    assert!(entry_a.read_completed);
    assert!(!entry_a.geometry_unchanged_proven);

    // Object B present and renamed, no baseline -> Unverifiable with currently_named only.
    let entry_b = &report.objects[1];
    assert_eq!(entry_b.object_id, UUID_B);
    assert_eq!(entry_b.category, ReconciliationCategory::Unverifiable);
    assert_eq!(entry_b.present_in_document, Some(true));
    assert!(entry_b.read_completed);
    assert!(!entry_b.comparable_baseline_present);
    assert!(!entry_b.geometry_unchanged_proven);
    assert_eq!(entry_b.currently_named.as_deref(), Some("Bracket_Renamed"));
    assert_eq!(entry_b.previously_named, None);
    assert_eq!(entry_b.reason, "no_comparable_baseline");

    // Historical export receipt stays historical, never newly exported.
    assert_eq!(report.summary.historical_receipts, 3);
    assert_eq!(report.summary.historical_export_receipts, 1);
    let export_receipt = report
        .receipts
        .iter()
        .find(|r| r.call_id == "call_export_1")
        .unwrap();
    assert_eq!(export_receipt.source, ReceiptSource::LocalExport);
    assert!(export_receipt.historical_only);
    assert!(!export_receipt.newly_executed);
    assert!(!export_receipt.newly_exported_file);
    assert_eq!(
        export_receipt.note,
        "historical_export_receipt_not_newly_exported"
    );
    assert_eq!(
        export_receipt.object_categories.get(UUID_A),
        Some(&ReconciliationCategory::Missing)
    );
    assert_eq!(
        export_receipt.object_categories.get(UUID_B),
        Some(&ReconciliationCategory::Unverifiable)
    );

    // Raw local fingerprint digest must never appear in serialized report output.
    let encoded = serde_json::to_string(&report).unwrap();
    assert!(!encoded.contains(&fp('a')));
    assert!(!encoded.contains(&fp('b')));
    assert_eq!(report.document.fingerprint_matched, Some(false));
    assert_eq!(report.document.units_matched, Some(true));
    assert_eq!(report.document.undo_serial_matched, Some(false));
    assert!(!report.document.authoritative_content_revision_available);
}

#[test]
fn changed_geometry_and_name_against_baseline_must_classify_changed_not_unchanged() {
    let capsule = sample_capsule_two_objects_and_export();
    let current = stale_doc_state(vec![UUID_A, UUID_B]);

    // UUID_A has matching comparable baseline geometry (still cannot prove global revision unchanged).
    // UUID_B has the SAME UUID but mismatched geometry (resized from 10x20x30 to 15x20x30) and renamed.
    let observations = vec![
        obs_present(UUID_A, Some("Plate"), Some(box_geometry(4.0, 8.0, 12.0))),
        obs_present(
            UUID_B,
            Some("Bracket_V2"),
            Some(box_geometry(15.0, 20.0, 30.0)),
        ),
    ];
    let baselines = vec![
        PriorObjectBaseline {
            object_id: UUID_A.into(),
            name: Some("Plate".into()),
            geometry: Some(box_geometry(4.0, 8.0, 12.0)),
        },
        PriorObjectBaseline {
            object_id: UUID_B.into(),
            name: Some("Bracket_V1".into()),
            geometry: Some(box_geometry(10.0, 20.0, 30.0)),
        },
    ];

    let report = reconcile(&capsule, &current, &observations, &baselines, None).unwrap();
    assert_eq!(report.summary.present, 1);
    assert_eq!(report.summary.changed, 1);
    assert_eq!(report.summary.missing, 0);
    assert_eq!(report.summary.unverifiable, 0);

    // UUID_A matches comparable baseline -> Present, yet geometry_unchanged_proven stays false.
    let entry_a = &report.objects[0];
    assert_eq!(entry_a.category, ReconciliationCategory::Present);
    assert!(!entry_a.geometry_unchanged_proven);
    assert!(entry_a.observed_changes.is_empty());

    // UUID_B has same UUID but mismatched geometry & name -> MUST be Changed.
    // (Specific mutation target: treating UUID equality as unchanged despite mismatched geometry fails here.)
    let entry_b = &report.objects[1];
    assert_eq!(entry_b.object_id, UUID_B);
    assert_eq!(entry_b.category, ReconciliationCategory::Changed);
    assert!(!entry_b.geometry_unchanged_proven);
    assert_eq!(entry_b.previously_named.as_deref(), Some("Bracket_V1"));
    assert_eq!(entry_b.currently_named.as_deref(), Some("Bracket_V2"));
    assert!(
        entry_b
            .observed_changes
            .contains(&"name_changed".to_owned())
    );
    assert!(
        entry_b
            .observed_changes
            .contains(&"geometry_bounds_changed".to_owned())
    );
    assert!(
        entry_b
            .observed_changes
            .contains(&"geometry_volume_changed".to_owned())
    );
}

#[test]
fn partial_read_budget_marks_unresolved_entries_unverifiable_never_unchanged() {
    let mut capsule = sample_capsule_two_objects_and_export();
    capsule.committed_objects.push(CommittedObject {
        object_id: UUID_C.into(),
        call_id: "call_model_3".into(),
        step_id: Some("rib".into()),
        operation: "narwhal_model".into(),
        undo_serial: Some(4),
    });
    capsule.spent_call_ids.push("call_model_3".into());

    let current = stale_doc_state(vec![UUID_A, UUID_B, UUID_C]);
    let observations = vec![obs_present(
        UUID_A,
        Some("Plate"),
        Some(box_geometry(4.0, 8.0, 12.0)),
    )];
    let baselines = vec![PriorObjectBaseline {
        object_id: UUID_A.into(),
        name: Some("Plate".into()),
        geometry: Some(box_geometry(4.0, 8.0, 12.0)),
    }];

    let report = reconcile(&capsule, &current, &observations, &baselines, Some(1)).unwrap();
    assert_eq!(report.summary.total_committed_objects, 3);
    assert_eq!(report.summary.read_budget, 1);
    assert_eq!(report.summary.reads_attempted, 1);
    assert_eq!(report.summary.unresolved_due_to_budget, 2);
    assert!(report.summary.read_budget_truncated);
    assert_eq!(report.summary.present, 1);
    assert_eq!(report.summary.unverifiable, 2);

    for skipped in [&report.objects[1], &report.objects[2]] {
        assert_eq!(skipped.category, ReconciliationCategory::Unverifiable);
        assert_eq!(skipped.present_in_document, None);
        assert!(!skipped.read_completed);
        assert!(!skipped.geometry_unchanged_proven);
        assert_eq!(skipped.reason, "read_budget_exceeded");
    }
}

#[test]
fn cross_document_unauthorized_unverified_and_strict_invalid_inputs_refuse() {
    let capsule = sample_capsule_two_objects_and_export();

    // Cross-document refusal at reconcile() and Conversation::reconcile_resume_capsule().
    let mut wrong_doc = stale_doc_state(vec![UUID_A, UUID_B]);
    wrong_doc.document_context = DOC_B.into();
    assert_eq!(
        reconcile(&capsule, &wrong_doc, &[], &[], None),
        Err("resume_document_context_mismatch")
    );

    let conv = Conversation::new(1, binding(DOC_A)).unwrap();
    assert_eq!(
        conv.reconcile_resume_capsule(
            binding(DOC_B),
            capsule.clone(),
            wrong_doc.clone(),
            vec![],
            vec![],
            None,
        ),
        Err("resume_document_context_mismatch")
    );

    // Unverified current read refuses.
    let mut unverified = stale_doc_state(vec![UUID_A, UUID_B]);
    unverified.current_read_verified = false;
    assert_eq!(
        reconcile(&capsule, &unverified, &[], &[], None),
        Err("resume_current_read_required")
    );

    // Unauthorized reads in binding refuse.
    let mut no_reads = binding(DOC_A);
    no_reads.allow_reads = false;
    assert_eq!(
        conv.reconcile_resume_capsule(
            no_reads,
            capsule.clone(),
            stale_doc_state(vec![UUID_A]),
            vec![],
            vec![],
            None,
        ),
        Err("resume_reads_not_authorized")
    );

    // Invalid read budgets refuse.
    assert_eq!(
        reconcile(&capsule, &stale_doc_state(vec![UUID_A]), &[], &[], Some(0)),
        Err("reconcile_budget_invalid")
    );
    assert_eq!(
        reconcile(&capsule, &stale_doc_state(vec![UUID_A]), &[], &[], Some(65)),
        Err("reconcile_budget_invalid")
    );

    // Unavailable observation carrying geometry refuses.
    let bad_obs = CurrentObjectObservation {
        object_id: UUID_A.into(),
        available: false,
        present_in_document: None,
        unavailable_reason: None,
        name: None,
        layer_id: None,
        visible: None,
        geometry: Some(box_geometry(1.0, 1.0, 1.0)),
    };
    assert_eq!(
        reconcile(
            &capsule,
            &stale_doc_state(vec![UUID_A]),
            &[bad_obs],
            &[],
            None
        ),
        Err("reconcile_invalid_observation")
    );

    // Unknown field in CurrentObjectObservation refuses (deny_unknown_fields).
    assert!(
        serde_json::from_value::<CurrentObjectObservation>(json!({
            "object_id": UUID_A,
            "available": true,
            "ticket": "forged"
        }))
        .is_err()
    );

    // Oversized / forbidden-key / unknown-field tool arguments refuse.
    let mut oversized = Map::new();
    oversized.insert(
        "capsule_json".into(),
        json!("x".repeat(MAX_CAPSULE_BYTES + 1)),
    );
    assert_eq!(
        modeling::validate_mcp("narwhal.reconcile_resume", &oversized),
        Err("capsule_size_budget")
    );

    let mut capsule_val = serde_json::to_value(&capsule).unwrap();
    capsule_val["build_authority"] = json!(true);
    let mut forbidden_args = Map::new();
    forbidden_args.insert("capsule_json".into(), json!(capsule_val.to_string()));
    assert_eq!(
        modeling::validate_mcp("narwhal.reconcile_resume", &forbidden_args),
        Err("capsule_forbidden_field")
    );

    let mut extra_key_args = Map::new();
    extra_key_args.insert("capsule_json".into(), json!(capsule.to_json().unwrap()));
    extra_key_args.insert("auto_replay".into(), json!(true));
    assert_eq!(
        modeling::validate_mcp("narwhal.reconcile_resume", &extra_key_args),
        Err("invalid_reconciliation_arguments")
    );

    // Metadata-only reader allowlist refuses modeling reconciliation tool.
    let mut valid_args = Map::new();
    valid_args.insert("capsule_json".into(), json!(capsule.to_json().unwrap()));
    valid_args.insert("read_budget".into(), json!(2));
    assert_eq!(
        catalog::validate_read("narwhal.reconcile_resume", &valid_args),
        Err("tool_not_allowed")
    );
    assert!(modeling::validate_mcp("narwhal.reconcile_resume", &valid_args).is_ok());
    assert!(
        catalog::validate(&ToolCall {
            id: "c1".into(),
            name: "narwhal_reconcile_resume".into(),
            arguments: valid_args,
        })
        .is_ok()
    );
}

#[test]
fn report_preserves_session_state_allows_fresh_plan_and_works_via_tool_and_ffi() {
    let b = binding(DOC_A);
    let capsule = sample_capsule_two_objects_and_export();
    let capsule_json = capsule.to_json().unwrap();
    let current = stale_doc_state(vec![UUID_B]);

    let mut conv = Conversation::new(1, b.clone()).unwrap();
    let before = conv.public_state();

    // Idempotent duplicate reconciliation call produces identical output and zero state mutation.
    let obs = vec![
        obs_missing(UUID_A),
        obs_present(
            UUID_B,
            Some("Bracket_New"),
            Some(box_geometry(10.0, 20.0, 30.0)),
        ),
    ];
    let first = conv
        .reconcile_resume_capsule(
            b.clone(),
            capsule.clone(),
            current.clone(),
            obs.clone(),
            vec![],
            None,
        )
        .unwrap();
    let second = conv
        .reconcile_resume_capsule(
            b.clone(),
            capsule.clone(),
            current.clone(),
            obs.clone(),
            vec![],
            None,
        )
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(first["status"], "resume_reconciliation_report");
    assert_eq!(first["resumed"], false);
    assert_eq!(first["authority_carried"], false);
    assert_eq!(conv.public_state(), before);

    // Stale resume_from_capsule is still refused after reconciliation.
    assert_eq!(
        conv.resume_from_capsule(b.clone(), capsule.clone(), current.clone()),
        Err("resume_document_changed")
    );

    // Explicit user may create a new plan afterward without carried authority.
    let fresh_plan: Plan = serde_json::from_value(json!({
        "version": 1,
        "goal": "Rebuild missing plate and inspect renamed bracket",
        "units": "Millimeters",
        "intent": "manufacturable",
        "questions": ["Confirm new bracket dimensions?"],
        "steps": [{
            "id": "s1",
            "depends_on": [],
            "inputs": [],
            "action": {"operation": "read", "arguments": {"tool": "narwhal.workspace", "arguments": {}}},
            "expected": {"kind": "metadata", "count": 1},
            "verify": [{"kind": "object_count", "count": 1}]
        }]
    }))
    .unwrap();
    let staged = conv.stage_plan_draft(b.clone(), fresh_plan).unwrap();
    assert_eq!(staged["status"], "plan_draft");
    assert_eq!(staged["action_approval"], false);
    assert_eq!(staged["plan_reviewed"], false);

    // Accepted provider tool route (`narwhal_reconcile_resume`) -> resolve_call + cancel/rebind controls.
    let ready = conv
        .begin(
            b.clone(),
            Some("Explain why resume was refused".into()),
            Value::Null,
            60_000,
            2048,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let tool_args = json!({"capsule_json": capsule_json, "read_budget": 1});
    let completed = conv.complete(
        tok.clone(),
        b.clone(),
        Some(raw_tool(
            "call_rec_1",
            "narwhal_reconcile_resume",
            &tool_args,
        )),
        None,
    );
    assert_eq!(completed["status"], "tool_calls");

    let resolved = conv.resolve_call(&tok, b.clone(), "call_rec_1").unwrap();
    assert_eq!(resolved["kind"], "resume_reconciliation");
    assert_eq!(resolved["arguments"]["read_budget"], 1);
    assert_eq!(resolved["arguments"]["object_ids"], json!([UUID_A]));

    // A full ToolResult wrapping the reconciliation report fits strictly inside the
    // 16,384-byte `Conversation::results` budget without abandoning the turn.
    let tool_result_vec = vec![ToolResult {
        call_id: "call_rec_1".into(),
        output: first.clone(),
        is_error: false,
    }];
    assert!(serde_json::to_vec(&tool_result_vec).unwrap().len() <= 16_384);

    // Cancel clears pending tool call; stale token cannot resolve or submit results afterward.
    let cancelled = conv.cancel();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(
        conv.resolve_call(&tok, b.clone(), "call_rec_1"),
        Err("no_pending_tools")
    );
    assert!(
        conv.results(
            tok,
            b.clone(),
            vec![ToolResult {
                call_id: "call_rec_1".into(),
                output: first.clone(),
                is_error: false,
            }]
        )
        .is_err()
    );

    // FFI JSON roundtrip for `op: "reconcile_resume_capsule"` and diagnostics trace check.
    let created = ffi_rpc(0, json!({"op": "create", "binding": b}));
    let handle = created["handle"].as_u64().unwrap();
    let ffi_resp = ffi_rpc(
        handle,
        json!({
            "op": "reconcile_resume_capsule",
            "binding": b,
            "capsule_json": capsule_json,
            "current": current,
            "observations": obs,
            "read_budget": 2
        }),
    );
    assert_eq!(ffi_resp["status"], "resume_reconciliation_report");
    let parsed_report: ResumeReconciliationReport =
        serde_json::from_value(ffi_resp["report"].clone()).unwrap();
    assert_eq!(parsed_report.summary.missing, 1);
    assert_eq!(parsed_report.summary.unverifiable, 1);

    let diag = ffi_rpc(handle, json!({"op": "diagnostics"}));
    let events = diag["events"].as_array().unwrap();
    assert!(events.iter().any(|e| {
        e["operation"] == "reconcile_resume_capsule"
            && e["response"]["status"] == "resume_reconciliation_report"
    }));
    let diag_raw = serde_json::to_string(&diag).unwrap();
    assert!(!diag_raw.contains(&fp('a')));
    assert!(!diag_raw.contains(&fp('b')));

    let closed = ffi_rpc(handle, json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
}

#[test]
fn incomplete_or_truncated_scan_without_observation_never_promotes_to_missing() {
    let capsule = sample_capsule_two_objects_and_export();
    let filler_ids: Vec<String> = (1..=MAX_EXISTING_OBJECTS)
        .map(|i| format!("11111111-1111-4111-8111-{i:012x}"))
        .collect();

    for completeness in [None, Some(false), Some(true)] {
        let current = ResumeDocumentState {
            document_context: DOC_A.into(),
            document_fingerprint: fp('b'),
            units: "Millimeters".into(),
            undo_top_serial: Some(5),
            existing_object_ids: filler_ids.clone(),
            current_read_verified: true,
            existing_object_ids_complete: completeness,
        };
        let report = reconcile(&capsule, &current, &[], &[], None).unwrap();
        assert!(!report.resumed);
        assert!(!report.authority_carried);
        assert!(!report.live_tickets_granted);
        assert!(!report.document.existing_object_ids_complete);
        assert_eq!(report.summary.missing, 0);
        assert_eq!(report.summary.unverifiable, 2);
        for entry in &report.objects {
            assert_eq!(entry.category, ReconciliationCategory::Unverifiable);
            assert_eq!(entry.present_in_document, None);
            assert!(!entry.read_completed);
            assert_eq!(entry.reason, "incomplete_object_scan_cannot_infer_missing");
        }
        let export_receipt = report
            .receipts
            .iter()
            .find(|r| r.call_id == "call_export_1")
            .unwrap();
        assert_eq!(
            export_receipt.object_categories.get(UUID_A),
            Some(&ReconciliationCategory::Unverifiable)
        );
        assert_eq!(
            export_receipt.object_categories.get(UUID_B),
            Some(&ReconciliationCategory::Unverifiable)
        );
    }

    // Even below MAX_EXISTING_OBJECTS, omitting scan completeness without an explicit observation refuses Missing inference.
    let unflagged = ResumeDocumentState {
        document_context: DOC_A.into(),
        document_fingerprint: fp('b'),
        units: "Millimeters".into(),
        undo_top_serial: Some(5),
        existing_object_ids: vec![UUID_B.into()],
        current_read_verified: true,
        existing_object_ids_complete: None,
    };
    let report = reconcile(&capsule, &unflagged, &[], &[], None).unwrap();
    assert_eq!(report.summary.missing, 0);
    assert_eq!(report.summary.unverifiable, 2);
    assert_eq!(
        report.objects[0].category,
        ReconciliationCategory::Unverifiable
    );
    assert_eq!(report.objects[0].present_in_document, None);
    assert!(!report.objects[0].read_completed);
    assert_eq!(
        report.objects[0].reason,
        "existence_unverified_without_observation"
    );
}

#[test]
fn failed_detail_read_of_known_existing_object_remains_unverifiable_with_deleted_control() {
    let mut capsule = sample_capsule_two_objects_and_export();
    capsule.committed_objects.push(CommittedObject {
        object_id: UUID_C.into(),
        call_id: "call_model_3".into(),
        step_id: Some("rib".into()),
        operation: "narwhal_model".into(),
        undo_serial: Some(4),
    });
    capsule.spent_call_ids.push("call_model_3".into());
    capsule.receipts.push(ReceiptProvenance {
        call_id: "call_model_3".into(),
        tool: "narwhal_model".into(),
        source: ReceiptSource::ModelingPublication,
        applied: true,
        undo_performed: false,
        undo_serial: Some(4),
        object_ids: vec![UUID_C.into()],
        confirmed: true,
    });

    // UUID_A exists in current document (position 1025 via bounded FindId), detail inspection failed.
    // UUID_B had a failed existence read.
    // UUID_C is genuinely deleted (confirmed object_not_found).
    let current = stale_doc_state(vec![UUID_A]);
    let observations = vec![
        CurrentObjectObservation {
            object_id: UUID_A.into(),
            available: false,
            present_in_document: Some(true),
            unavailable_reason: Some("inspection_failed".into()),
            name: None,
            layer_id: None,
            visible: None,
            geometry: None,
        },
        CurrentObjectObservation {
            object_id: UUID_B.into(),
            available: false,
            present_in_document: None,
            unavailable_reason: Some("existence_read_failed".into()),
            name: None,
            layer_id: None,
            visible: None,
            geometry: None,
        },
        CurrentObjectObservation {
            object_id: UUID_C.into(),
            available: false,
            present_in_document: Some(false),
            unavailable_reason: Some("object_not_found".into()),
            name: None,
            layer_id: None,
            visible: None,
            geometry: None,
        },
    ];

    let report = reconcile(&capsule, &current, &observations, &[], None).unwrap();
    assert!(!report.resumed);
    assert!(!report.authority_carried);
    assert!(!report.live_tickets_granted);
    assert!(!report.build_authority_granted);
    assert!(!report.image_consent_granted);
    assert!(!report.export_consent_granted);
    assert!(!report.edits_replayed);
    assert!(report.requires_fresh_plan_and_authority);
    assert_eq!(report.summary.missing, 1);
    assert_eq!(report.summary.unverifiable, 2);

    let entry_a = &report.objects[0];
    assert_eq!(entry_a.category, ReconciliationCategory::Unverifiable);
    assert_eq!(entry_a.present_in_document, Some(true));
    assert!(!entry_a.read_completed);
    assert_eq!(entry_a.reason, "inspection_failed");

    let entry_b = &report.objects[1];
    assert_eq!(entry_b.category, ReconciliationCategory::Unverifiable);
    assert_eq!(entry_b.present_in_document, None);
    assert!(!entry_b.read_completed);
    assert_eq!(entry_b.reason, "existence_read_failed");

    let entry_c = &report.objects[2];
    assert_eq!(entry_c.category, ReconciliationCategory::Missing);
    assert_eq!(entry_c.present_in_document, Some(false));
    assert!(entry_c.read_completed);
    assert_eq!(entry_c.reason, "object_not_found");

    // Cross-document refusal remains enforced.
    let mut wrong_doc = current.clone();
    wrong_doc.document_context = DOC_B.into();
    assert_eq!(
        reconcile(&capsule, &wrong_doc, &observations, &[], None),
        Err("resume_document_context_mismatch")
    );

    // Contradictory observation states are rejected.
    let contradictory = CurrentObjectObservation {
        object_id: UUID_C.into(),
        available: false,
        present_in_document: Some(false),
        unavailable_reason: Some("inspection_failed".into()),
        name: None,
        layer_id: None,
        visible: None,
        geometry: None,
    };
    assert_eq!(
        reconcile(&capsule, &current, &[contradictory], &[], None),
        Err("reconcile_invalid_observation")
    );
    let available_with_reason = CurrentObjectObservation {
        object_id: UUID_A.into(),
        available: true,
        present_in_document: Some(true),
        unavailable_reason: Some("inspection_failed".into()),
        name: None,
        layer_id: None,
        visible: None,
        geometry: None,
    };
    assert_eq!(
        reconcile(&capsule, &current, &[available_with_reason], &[], None),
        Err("reconcile_invalid_observation")
    );
}
