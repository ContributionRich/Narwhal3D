//! Wave 30 independent acceptance tests for pre-approval staged replacement
//! impact reports keyed to existing modeling tickets (Issue #634).
//!
//! Exercises the real `narwhal_workflow_json` C ABI and `Conversation` accepted-call
//! route with independent literal expectations. No mocks, host, or kernel.

use narwhal_automation::{
    conversation::{Binding, Config, Conversation, Token},
    impact_report::{
        GeometryEvidence, IMPACT_REPORT_SCHEMA_VERSION, InspectedObject, MAX_INSPECTED_OBJECTS,
        ObjectAttributes,
    },
    modeling::{Context as ModelingContext, Mode, Ticket},
    narwhal_workflow_json,
    provider::Provider,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const UUID_A: &str = "00000000-0000-0000-0000-00000000000a";
const UUID_B: &str = "00000000-0000-0000-0000-00000000000b";
const UUID_C: &str = "00000000-0000-0000-0000-00000000000c";
const LAYER_UUID: &str = "00000000-0000-0000-0000-000000000001";
const DOC_D: &str = "0000000000000000000000000000000d";
const FP_R1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const FP_R2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

fn ffi(handle: u64, payload: Value) -> Value {
    let input = serde_json::to_vec(&payload).expect("serialize request");
    let mut output = vec![0u8; 524_288];
    let written = unsafe {
        narwhal_workflow_json(
            handle,
            input.as_ptr(),
            input.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    assert!(written > 0, "narwhal_workflow_json returned {written}");
    serde_json::from_slice(&output[..written as usize]).expect("valid json response")
}

fn binding(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture-model".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn modeling_ctx(doc: &str, fingerprint: &str, serial: u64) -> ModelingContext {
    ModelingContext {
        document_session: doc.into(),
        fingerprint: fingerprint.into(),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: serial,
    }
}

fn raw_model_reply(call_id: &str, batch: &Value) -> String {
    serde_json::to_string(&json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": "narwhal_model",
                        "arguments": batch.to_string()
                    }
                }]
            }
        }],
        "usage": {"prompt_tokens": 32, "completion_tokens": 24, "total_tokens": 56}
    }))
    .expect("serialize fake provider reply")
}

fn solid_object(id: &str, name: &str, locked: bool, layer_locked: bool) -> InspectedObject {
    let mut faces = BTreeMap::new();
    faces.insert("plane".to_string(), 6);
    InspectedObject {
        object_id: id.into(),
        available: Some(true),
        code: None,
        name: Some(name.into()),
        locked: Some(locked),
        layer_locked: Some(layer_locked),
        attributes: Some(ObjectAttributes {
            layer_id: Some(LAYER_UUID.into()),
            color: Some([120, 140, 160, 255]),
            color_source: Some("ObjectColorSource.ColorFromLayer".into()),
            visible: Some(true),
        }),
        geometry: Some(GeometryEvidence {
            available: Some(true),
            code: None,
            valid: Some(true),
            geometry_type: Some("Brep".into()),
            bounds: Some([[0.0, 0.0, 0.0], [10.0, 20.0, 30.0]]),
            solid: Some(true),
            airtight: Some(true),
            volume: Some(6000.0),
            closed: None,
            planar: None,
            degree: None,
            recipe_kind: Some("box".into()),
            face_types: Some(faces),
        }),
    }
}

fn read_a_replace_b_batch() -> Value {
    json!({
        "label": "read A, replace B",
        "steps": [
            {
                "id": "step_read_a",
                "name": "ReferenceA",
                "publish": false,
                "replace": null,
                "action": {
                    "op": "transform",
                    "source": UUID_A,
                    "translation": [5.0, 0.0, 0.0],
                    "scale": [1.0, 1.0, 1.0],
                    "center": [0.0, 0.0, 0.0],
                    "rotation_degrees": 0.0,
                    "axis": [0.0, 0.0, 1.0]
                }
            },
            {
                "id": "step_replace_b",
                "name": "UpdatedB",
                "publish": true,
                "replace": UUID_B,
                "action": {
                    "op": "transform",
                    "source": UUID_B,
                    "translation": [0.0, 10.0, 0.0],
                    "scale": [1.0, 1.0, 1.0],
                    "center": [0.0, 0.0, 0.0],
                    "rotation_degrees": 0.0,
                    "axis": [0.0, 0.0, 1.0]
                }
            }
        ]
    })
}

fn stage_via_ffi(batch: &Value, call_id: &str, ctx: &ModelingContext) -> (u64, Ticket, Value) {
    let b = binding(DOC_D);
    let created = ffi(0, json!({"op": "create", "binding": b}));
    assert_eq!(created["status"], "created");
    let handle = created["handle"].as_u64().expect("session handle");

    let begun = ffi(
        handle,
        json!({
            "op": "begin",
            "binding": b,
            "text": "Replace B using A as reference",
            "context": {"document_summary": {"units": "Millimeters"}},
            "timeout_ms": 30000,
            "max_tokens": 512
        }),
    );
    assert_eq!(begun["status"], "ready");
    let token: Token = serde_json::from_value(begun["token"].clone()).expect("token");

    let completed = ffi(
        handle,
        json!({
            "op": "complete",
            "token": token,
            "binding": b,
            "raw": raw_model_reply(call_id, batch),
            "failure": null
        }),
    );
    assert_eq!(completed["status"], "tool_calls");

    let resolved = ffi(
        handle,
        json!({
            "op": "resolve_call",
            "token": token,
            "binding": b,
            "call_id": call_id
        }),
    );
    assert_eq!(resolved["kind"], "modeling_batch");

    let staged = ffi(
        handle,
        json!({
            "op": "stage_modeling",
            "owner": token,
            "binding": b,
            "call_id": call_id,
            "context": ctx
        }),
    );
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).expect("ticket");
    (handle, ticket, staged)
}

#[test]
fn two_step_read_a_replace_b_classifies_targets_and_protects_c() {
    let ctx = modeling_ctx(DOC_D, FP_R1, 4);
    let (handle, ticket, staged) = stage_via_ffi(&read_a_replace_b_batch(), "call_ab", &ctx);
    assert_eq!(staged["impact_targets"], json!([UUID_A, UUID_B]));

    let inspected = vec![
        solid_object(UUID_A, "GuidePartA", false, false),
        solid_object(UUID_B, "TargetPartB", false, false),
        solid_object(UUID_C, "ProtectedPartC", false, false),
    ];

    let resp = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": inspected
        }),
    );
    assert_eq!(resp["status"], "modeling_impact_report");

    // Raw local document digest must never leak into the report payload.
    let serialized = serde_json::to_string(&resp).expect("serialize response");
    assert!(!serialized.contains(FP_R1));

    let report = &resp["report"];
    assert_eq!(report["schema_version"], IMPACT_REPORT_SCHEMA_VERSION);
    assert_eq!(report["ticket"], json!(ticket));
    assert_eq!(report["mode"], "review");
    assert_eq!(report["ticket_state"], "awaiting_review");
    assert_eq!(report["approval_granted"], false);
    assert_eq!(report["requires_owner_decision"], true);
    assert_eq!(report["publication_callbacks"], 0);
    assert_eq!(report["document_undo_steps"], 0);
    assert_eq!(report["context"]["document_session"], DOC_D);
    assert_eq!(report["context"]["units"], "Millimeters");
    assert_eq!(report["context"]["undo_top_serial"], 4);
    assert_eq!(report["context"]["context_bound"], true);
    assert_eq!(report["context"]["fingerprint_matched"], true);
    assert_eq!(report["context"]["raw_fingerprint_exposed"], false);

    // Independent literal control from Issue #634.
    assert_eq!(report["dependencies_read"], json!([UUID_A, UUID_B]));
    assert_eq!(report["read_only_dependencies"], json!([UUID_A]));
    assert_eq!(report["replacements"], json!([UUID_B]));
    assert_eq!(report["new_outputs"], json!([]));
    assert_eq!(report["protected_unaffected"], json!([UUID_C]));
    assert_eq!(report["geometry_impact_present"], true);
    assert_eq!(report["unavailable_measurement_targets"], json!([]));

    let targets = report["targets"].as_array().expect("targets array");
    assert_eq!(targets.len(), 2);

    let target_a = targets
        .iter()
        .find(|t| t["object_id"] == UUID_A)
        .expect("target A");
    assert_eq!(target_a["role"], "read_only_dependency");
    assert_eq!(target_a["impact_kind"], "read_only");
    assert_eq!(target_a["preserved_identity"], true);
    assert_eq!(target_a["deleted_and_recreated"], false);
    assert_eq!(target_a["geometry_changed"], false);
    assert_eq!(target_a["exact_geometry_unchanged"], true);
    assert_eq!(target_a["attributes_changed"], false);
    assert_eq!(target_a["replacing_step"], Value::Null);
    assert_eq!(target_a["referencing_steps"], json!(["step_read_a"]));
    assert_eq!(target_a["evidence"]["measurements_available"], true);

    let target_b = targets
        .iter()
        .find(|t| t["object_id"] == UUID_B)
        .expect("target B");
    assert_eq!(target_b["role"], "replacement");
    assert_eq!(target_b["impact_kind"], "geometry_replacement");
    assert_eq!(target_b["preserved_identity"], true);
    assert_eq!(target_b["deleted_and_recreated"], false);
    assert_eq!(target_b["geometry_changed"], true);
    assert_eq!(target_b["exact_geometry_unchanged"], false);
    assert_eq!(target_b["replacing_step"], "step_replace_b");
    assert_eq!(target_b["evidence"]["measurements_available"], true);

    // Report grants no approval: consuming without decide_modeling still refuses.
    let consume = ffi(
        handle,
        json!({
            "op": "consume_modeling",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx
        }),
    );
    assert_eq!(consume["status"], "failed");
    assert_eq!(consume["code"], "modeling_approval_required");

    let closed = ffi(handle, json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
}

#[test]
fn attributes_rename_reports_name_only_impact_and_exact_geometry_unchanged() {
    let ctx = modeling_ctx(DOC_D, FP_R1, 2);
    let rename_batch = json!({
        "label": "rename bracket",
        "steps": [{
            "id": "rename_b",
            "name": "RenamedBracket",
            "publish": true,
            "replace": UUID_B,
            "action": {
                "op": "attributes",
                "source": UUID_B,
                "name": "RenamedBracket"
            }
        }]
    });
    let (handle, ticket, _) = stage_via_ffi(&rename_batch, "call_rename", &ctx);

    let resp = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [
                solid_object(UUID_B, "OldBracket", false, false),
                solid_object(UUID_C, "UntouchedPart", false, false)
            ]
        }),
    );
    assert_eq!(resp["status"], "modeling_impact_report");
    let report = &resp["report"];
    assert_eq!(report["dependencies_read"], json!([UUID_B]));
    assert_eq!(report["read_only_dependencies"], json!([]));
    assert_eq!(report["replacements"], json!([UUID_B]));
    assert_eq!(report["new_outputs"], json!([]));
    assert_eq!(report["protected_unaffected"], json!([UUID_C]));
    assert_eq!(report["geometry_impact_present"], false);

    let target_b = &report["targets"][0];
    assert_eq!(target_b["object_id"], UUID_B);
    assert_eq!(target_b["role"], "replacement");
    assert_eq!(target_b["impact_kind"], "name_only");
    assert_eq!(target_b["preserved_identity"], true);
    assert_eq!(target_b["deleted_and_recreated"], false);
    assert_eq!(target_b["geometry_changed"], false);
    assert_eq!(target_b["exact_geometry_unchanged"], true);
    assert_eq!(target_b["attributes_changed"], true);
    assert_eq!(target_b["changed_attribute_fields"], json!(["name"]));

    let out = &report["proposed_outputs"][0];
    assert_eq!(out["step_id"], "rename_b");
    assert_eq!(out["impact_kind"], "name_only");
    assert_eq!(out["geometry_changed"], false);
    assert_eq!(out["exact_geometry_unchanged"], true);
    assert_eq!(out["creates_new_object"], false);

    assert_eq!(ffi(handle, json!({"op": "close"}))["status"], "closed");

    // Multi-attribute edit (name + color) is attributes_only, still exact_geometry_unchanged.
    let attr_batch = json!({
        "label": "recolor and rename",
        "steps": [{
            "id": "attr_b",
            "name": "RedBracket",
            "publish": true,
            "replace": UUID_B,
            "action": {
                "op": "attributes",
                "source": UUID_B,
                "name": "RedBracket",
                "color": [220, 40, 40]
            }
        }]
    });
    let (h2, t2, _) = stage_via_ffi(&attr_batch, "call_attrs", &ctx);
    let r2 = ffi(
        h2,
        json!({
            "op": "modeling_impact_report",
            "ticket": t2,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [solid_object(UUID_B, "OldBracket", false, false)]
        }),
    );
    assert_eq!(r2["status"], "modeling_impact_report");
    assert_eq!(r2["report"]["geometry_impact_present"], false);
    assert_eq!(r2["report"]["targets"][0]["impact_kind"], "attributes_only");
    assert_eq!(
        r2["report"]["targets"][0]["changed_attribute_fields"],
        json!(["name", "color"])
    );
    assert_eq!(r2["report"]["targets"][0]["exact_geometry_unchanged"], true);
    assert_eq!(ffi(h2, json!({"op": "close"}))["status"], "closed");
}

#[test]
fn missing_and_locked_targets_refuse_by_name_while_locked_readonly_dep_allowed() {
    let ctx = modeling_ctx(DOC_D, FP_R1, 1);
    let (handle, ticket, _) = stage_via_ffi(&read_a_replace_b_batch(), "call_lock", &ctx);

    // 1. Missing replacement target B (omitted) -> refuses by name.
    let missing_omitted = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [solid_object(UUID_A, "A", false, false)]
        }),
    );
    assert_eq!(missing_omitted["status"], "failed");
    assert_eq!(missing_omitted["code"], "impact_target_missing");

    // 2. Missing replacement target B (explicitly unavailable) -> refuses by name.
    let missing_explicit = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [
                solid_object(UUID_A, "A", false, false),
                {"object_id": UUID_B, "available": false, "code": "object_not_found"}
            ]
        }),
    );
    assert_eq!(missing_explicit["status"], "failed");
    assert_eq!(missing_explicit["code"], "impact_target_missing");

    // 3. Missing read-only dependency A -> refuses by name.
    let missing_dep = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [solid_object(UUID_B, "B", false, false)]
        }),
    );
    assert_eq!(missing_dep["status"], "failed");
    assert_eq!(missing_dep["code"], "impact_target_missing");

    // 4. Locked replacement target B -> refuses by name.
    let locked_obj = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [
                solid_object(UUID_A, "A", false, false),
                solid_object(UUID_B, "B", true, false)
            ]
        }),
    );
    assert_eq!(locked_obj["status"], "failed");
    assert_eq!(locked_obj["code"], "impact_target_locked");

    // 5. Replacement target B on locked layer -> refuses by name.
    let locked_layer = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [
                solid_object(UUID_A, "A", false, false),
                solid_object(UUID_B, "B", false, true)
            ]
        }),
    );
    assert_eq!(locked_layer["status"], "failed");
    assert_eq!(locked_layer["code"], "impact_target_layer_locked");

    // 6. Locked read-only dependency A with unlocked replacement target B -> allowed.
    let locked_readonly_ok = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [
                solid_object(UUID_A, "LockedReferenceA", true, true),
                solid_object(UUID_B, "UnlockedTargetB", false, false)
            ]
        }),
    );
    assert_eq!(locked_readonly_ok["status"], "modeling_impact_report");
    let target_a = locked_readonly_ok["report"]["targets"]
        .as_array()
        .expect("targets")
        .iter()
        .find(|t| t["object_id"] == UUID_A)
        .expect("target A");
    assert_eq!(target_a["role"], "read_only_dependency");
    assert_eq!(target_a["evidence"]["locked"], true);
    assert_eq!(target_a["evidence"]["layer_locked"], true);

    assert_eq!(ffi(handle, json!({"op": "close"}))["status"], "closed");
}

#[test]
fn unavailable_measurements_reported_honestly_without_fabrication() {
    let ctx = modeling_ctx(DOC_D, FP_R1, 1);
    let (handle, ticket, _) = stage_via_ffi(&read_a_replace_b_batch(), "call_unavail", &ctx);

    let a_no_geom = InspectedObject {
        object_id: UUID_A.into(),
        available: Some(true),
        code: None,
        name: Some("NoGeomA".into()),
        locked: Some(false),
        layer_locked: Some(false),
        attributes: None,
        geometry: None,
    };
    let b_unavail_geom = InspectedObject {
        object_id: UUID_B.into(),
        available: Some(true),
        code: None,
        name: Some("UnmeasuredB".into()),
        locked: Some(false),
        layer_locked: Some(false),
        attributes: Some(ObjectAttributes {
            layer_id: Some(LAYER_UUID.into()),
            color: Some([255, 255, 255, 255]),
            color_source: None,
            visible: Some(true),
        }),
        geometry: Some(GeometryEvidence {
            available: Some(false),
            code: Some("exact_measurement_unavailable".into()),
            valid: None,
            geometry_type: None,
            bounds: None,
            solid: None,
            airtight: None,
            volume: None,
            closed: None,
            planar: None,
            degree: None,
            recipe_kind: None,
            face_types: None,
        }),
    };

    let resp = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [a_no_geom, b_unavail_geom]
        }),
    );
    assert_eq!(resp["status"], "modeling_impact_report");
    let report = &resp["report"];
    assert_eq!(
        report["unavailable_measurement_targets"],
        json!([UUID_A, UUID_B])
    );

    let targets = report["targets"].as_array().expect("targets");
    let ev_a = &targets
        .iter()
        .find(|t| t["object_id"] == UUID_A)
        .expect("A")["evidence"];
    assert_eq!(ev_a["attributes_available"], false);
    assert_eq!(ev_a["measurements_available"], false);
    assert_eq!(
        ev_a["measurement_code"],
        "geometry_measurements_unavailable"
    );
    assert_eq!(ev_a["geometry"], Value::Null);

    let ev_b = &targets
        .iter()
        .find(|t| t["object_id"] == UUID_B)
        .expect("B")["evidence"];
    assert_eq!(ev_b["attributes_available"], true);
    assert_eq!(ev_b["measurements_available"], false);
    assert_eq!(ev_b["measurement_code"], "exact_measurement_unavailable");
    assert_eq!(ev_b["geometry"]["volume"], Value::Null);
    assert_eq!(ev_b["geometry"]["bounds"], Value::Null);

    assert_eq!(ffi(handle, json!({"op": "close"}))["status"], "closed");
}

#[test]
fn document_edit_between_report_and_decision_invalidates_report_and_ticket() {
    let ctx_r1 = modeling_ctx(DOC_D, FP_R1, 10);
    let ctx_r2 = modeling_ctx(DOC_D, FP_R2, 11);
    let (handle, ticket, _) = stage_via_ffi(&read_a_replace_b_batch(), "call_stale", &ctx_r1);

    let inspected = vec![
        solid_object(UUID_A, "A", false, false),
        solid_object(UUID_B, "B", false, false),
    ];

    // Step 1: Impact report at R1 succeeds.
    let ok = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx_r1,
            "inspected_objects": inspected
        }),
    );
    assert_eq!(ok["status"], "modeling_impact_report");

    // Step 2: Document is edited (R1 -> R2). Decision at R2 refuses and invalidates ticket.
    let decision = ffi(
        handle,
        json!({
            "op": "decide_modeling",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx_r2,
            "allow": true
        }),
    );
    assert_eq!(decision["status"], "failed");
    assert_eq!(decision["code"], "modeling_context_stale");

    // Step 3: Neither a fresh report at R2 nor a replayed report at R1 can revive/reapprove the ticket.
    for ctx in [&ctx_r2, &ctx_r1] {
        let retry_report = ffi(
            handle,
            json!({
                "op": "modeling_impact_report",
                "ticket": ticket,
                "binding": binding(DOC_D),
                "current": ctx,
                "inspected_objects": inspected
            }),
        );
        assert_eq!(retry_report["status"], "failed");
        assert_eq!(retry_report["code"], "modeling_ticket_spent");

        let retry_consume = ffi(
            handle,
            json!({
                "op": "consume_modeling",
                "ticket": ticket,
                "binding": binding(DOC_D),
                "current": ctx
            }),
        );
        assert_eq!(retry_consume["status"], "failed");
        assert_eq!(retry_consume["code"], "modeling_ticket_spent");
    }

    assert_eq!(ffi(handle, json!({"op": "close"}))["status"], "closed");

    // Also verify edit BEFORE report invalidates ticket immediately.
    let (h2, t2, _) = stage_via_ffi(&read_a_replace_b_batch(), "call_stale_pre", &ctx_r1);
    let stale_report = ffi(
        h2,
        json!({
            "op": "modeling_impact_report",
            "ticket": t2,
            "binding": binding(DOC_D),
            "current": ctx_r2,
            "inspected_objects": inspected
        }),
    );
    assert_eq!(stale_report["status"], "failed");
    assert_eq!(stale_report["code"], "modeling_context_stale");

    let late_decide = ffi(
        h2,
        json!({
            "op": "decide_modeling",
            "ticket": t2,
            "binding": binding(DOC_D),
            "current": ctx_r1,
            "allow": true
        }),
    );
    assert_eq!(late_decide["status"], "failed");
    assert_eq!(late_decide["code"], "modeling_ticket_spent");
    assert_eq!(ffi(h2, json!({"op": "close"}))["status"], "closed");
}

#[test]
fn lifecycle_controls_idempotence_cancel_rebind_consumed_and_capsule() {
    let ctx = modeling_ctx(DOC_D, FP_R1, 3);
    let inspected = vec![
        solid_object(UUID_A, "A", false, false),
        solid_object(UUID_B, "B", false, false),
        solid_object(UUID_C, "C", false, false),
    ];

    // 1. Idempotent duplicate impact report request adds zero second effects and zero approval.
    let (h1, t1, _) = stage_via_ffi(&read_a_replace_b_batch(), "call_idem", &ctx);
    let r1 = ffi(
        h1,
        json!({
            "op": "modeling_impact_report",
            "ticket": t1,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": inspected
        }),
    );
    let r2 = ffi(
        h1,
        json!({
            "op": "modeling_impact_report",
            "ticket": t1,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": inspected
        }),
    );
    assert_eq!(r1, r2);
    assert_eq!(r1["report"]["approval_granted"], false);

    // 2. Approve and consume -> impact report afterward refuses as spent.
    assert_eq!(
        ffi(
            h1,
            json!({
                "op": "decide_modeling",
                "ticket": t1,
                "binding": binding(DOC_D),
                "current": ctx,
                "allow": true
            })
        )["status"],
        "modeling_approved"
    );
    assert_eq!(
        ffi(
            h1,
            json!({
                "op": "consume_modeling",
                "ticket": t1,
                "binding": binding(DOC_D),
                "current": ctx
            })
        )["status"],
        "modeling_consumed"
    );
    let after_consume = ffi(
        h1,
        json!({
            "op": "modeling_impact_report",
            "ticket": t1,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": inspected
        }),
    );
    assert_eq!(after_consume["status"], "failed");
    assert_eq!(after_consume["code"], "modeling_ticket_spent");
    assert_eq!(ffi(h1, json!({"op": "close"}))["status"], "closed");

    // 3. Cancel invalidates staged ticket.
    let (h2, t2, _) = stage_via_ffi(&read_a_replace_b_batch(), "call_cancel", &ctx);
    assert_eq!(ffi(h2, json!({"op": "cancel"}))["status"], "cancelled");
    let after_cancel = ffi(
        h2,
        json!({
            "op": "modeling_impact_report",
            "ticket": t2,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": inspected
        }),
    );
    assert_eq!(after_cancel["status"], "failed");
    assert_eq!(after_cancel["code"], "stale_modeling_ticket");
    assert_eq!(ffi(h2, json!({"op": "close"}))["status"], "closed");

    // 4. Session replacement (reset/rebind) invalidates staged ticket.
    let (h3, t3, _) = stage_via_ffi(&read_a_replace_b_batch(), "call_rebind", &ctx);
    let reset = ffi(h3, json!({"op": "reset", "binding": binding(DOC_D)}));
    assert_eq!(reset["status"], "reset");
    let after_rebind = ffi(
        h3,
        json!({
            "op": "modeling_impact_report",
            "ticket": t3,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": inspected
        }),
    );
    assert_eq!(after_rebind["status"], "failed");
    assert_eq!(after_rebind["code"], "stale_modeling_ticket");
    assert_eq!(ffi(h3, json!({"op": "close"}))["status"], "closed");

    // 5. Imported resume capsule carries zero tickets or modeling authority.
    let (h4, t4, _) = stage_via_ffi(&read_a_replace_b_batch(), "call_cap", &ctx);
    let exported = ffi(
        h4,
        json!({
            "op": "export_resume_capsule",
            "document_fingerprint": FP_R1,
            "units": "Millimeters",
            "undo_top_serial": 3,
            "unresolved_notes": ["pending review"]
        }),
    );
    assert_eq!(exported["status"], "resume_capsule");
    assert_eq!(exported["authority_carried"], false);
    let capsule_json = exported["capsule_json"]
        .as_str()
        .expect("capsule_json")
        .to_string();
    assert_eq!(ffi(h4, json!({"op": "close"}))["status"], "closed");

    let h5 = ffi(0, json!({"op": "create", "binding": binding(DOC_D)}))["handle"]
        .as_u64()
        .expect("new handle");
    let resumed = ffi(
        h5,
        json!({
            "op": "resume_from_capsule",
            "binding": binding(DOC_D),
            "capsule_json": capsule_json,
            "current": {
                "document_context": DOC_D,
                "document_fingerprint": FP_R1,
                "units": "Millimeters",
                "undo_top_serial": 3,
                "current_read_verified": true,
                "existing_object_ids": [UUID_A, UUID_B, UUID_C]
            }
        }),
    );
    assert_eq!(resumed["status"], "resumed");
    assert_eq!(resumed["authority_carried"], false);
    let old_ticket_on_resumed = ffi(
        h5,
        json!({
            "op": "modeling_impact_report",
            "ticket": t4,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": inspected
        }),
    );
    assert_eq!(old_ticket_on_resumed["status"], "failed");
    assert_eq!(old_ticket_on_resumed["code"], "stale_modeling_ticket");
    assert_eq!(ffi(h5, json!({"op": "close"}))["status"], "closed");
}

#[test]
fn strict_schema_unknown_fields_and_bounds_refused() {
    let ctx = modeling_ctx(DOC_D, FP_R1, 1);
    let (handle, ticket, _) = stage_via_ffi(&read_a_replace_b_batch(), "call_bounds", &ctx);

    // 1. Unknown top-level field rejected.
    let unknown_top = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [],
            "auto_approve": true
        }),
    );
    assert_eq!(unknown_top["status"], "failed");
    assert_eq!(unknown_top["code"], "invalid_request");

    // 2. Unknown field inside inspected object rejected.
    let unknown_obj = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [{
                "object_id": UUID_A,
                "extra_authority": true
            }]
        }),
    );
    assert_eq!(unknown_obj["status"], "failed");
    assert_eq!(unknown_obj["code"], "invalid_request");

    // 3. Invalid UUID rejected.
    let bad_uuid = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [{
                "object_id": "not-a-uuid"
            }]
        }),
    );
    assert_eq!(bad_uuid["status"], "failed");
    assert_eq!(bad_uuid["code"], "invalid_impact_object_id");

    // 4. Duplicate object ID (case-insensitive) rejected.
    let dup_id = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [
                solid_object(UUID_A, "A1", false, false),
                solid_object(&UUID_A.to_ascii_uppercase(), "A2", false, false)
            ]
        }),
    );
    assert_eq!(dup_id["status"], "failed");
    assert_eq!(dup_id["code"], "duplicate_impact_object");

    // 5. Inverted bounds rejected.
    let mut bad_bounds = solid_object(UUID_A, "A", false, false);
    if let Some(geom) = bad_bounds.geometry.as_mut() {
        geom.bounds = Some([[10.0, 0.0, 0.0], [5.0, 1.0, 1.0]]);
    }
    let bad_bounds_resp = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": [bad_bounds, solid_object(UUID_B, "B", false, false)]
        }),
    );
    assert_eq!(bad_bounds_resp["status"], "failed");
    assert_eq!(bad_bounds_resp["code"], "invalid_impact_inspection");

    // 6. Over-budget inspected_objects (> MAX_INSPECTED_OBJECTS) rejected.
    let mut over_budget = Vec::with_capacity(MAX_INSPECTED_OBJECTS + 1);
    for i in 0..=MAX_INSPECTED_OBJECTS {
        let id = format!("00000000-0000-0000-0000-{i:012x}");
        over_budget.push(solid_object(&id, "Obj", false, false));
    }
    let budget_resp = ffi(
        handle,
        json!({
            "op": "modeling_impact_report",
            "ticket": ticket,
            "binding": binding(DOC_D),
            "current": ctx,
            "inspected_objects": over_budget
        }),
    );
    assert_eq!(budget_resp["status"], "failed");
    assert_eq!(budget_resp["code"], "impact_inspection_budget");

    assert_eq!(ffi(handle, json!({"op": "close"}))["status"], "closed");
}

#[test]
fn mixed_batch_distinguishes_new_outputs_replacements_and_build_mode_state() {
    let ctx = modeling_ctx(DOC_D, FP_R1, 5);
    let mixed_batch = json!({
        "label": "add box and replace B",
        "steps": [
            {
                "id": "new_box",
                "name": "AddedBox",
                "publish": true,
                "replace": null,
                "action": {
                    "op": "box",
                    "origin": [0.0, 0.0, 0.0],
                    "size": [10.0, 10.0, 10.0]
                }
            },
            {
                "id": "read_a_only",
                "name": "RefA",
                "publish": false,
                "replace": null,
                "action": {
                    "op": "transform",
                    "source": UUID_A,
                    "translation": [1.0, 0.0, 0.0],
                    "scale": [1.0, 1.0, 1.0],
                    "center": [0.0, 0.0, 0.0],
                    "rotation_degrees": 0.0,
                    "axis": [0.0, 0.0, 1.0]
                }
            },
            {
                "id": "rep_b",
                "name": "ReplacedB",
                "publish": true,
                "replace": UUID_B,
                "action": {
                    "op": "transform",
                    "source": UUID_B,
                    "translation": [2.0, 0.0, 0.0],
                    "scale": [1.0, 1.0, 1.0],
                    "center": [0.0, 0.0, 0.0],
                    "rotation_degrees": 0.0,
                    "axis": [0.0, 0.0, 1.0]
                }
            }
        ]
    });

    // Also test direct Conversation API in Build mode to verify ticket_state = approved_unconsumed
    // while report itself still has approval_granted = false.
    let mut conv = Conversation::new(1, binding(DOC_D)).expect("conversation");
    conv.modeling_mode(Mode::Build).expect("build mode");
    let ready = conv
        .begin(
            binding(DOC_D),
            Some("Add box and replace B".into()),
            json!({"document_summary": {"units": "Millimeters"}}),
            30_000,
            512,
        )
        .expect("begin");
    let token: Token = serde_json::from_value(ready["token"].clone()).expect("token");
    conv.complete(
        token.clone(),
        binding(DOC_D),
        Some(raw_model_reply("call_mix", &mixed_batch)),
        None,
    );
    let staged = conv
        .stage_modeling(token, binding(DOC_D), "call_mix".into(), ctx.clone())
        .expect("stage");
    assert_eq!(staged["status"], "modeling_approved");
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).expect("ticket");

    let resp = conv
        .modeling_impact_report(
            ticket,
            binding(DOC_D),
            ctx,
            vec![
                solid_object(UUID_A, "A", false, false),
                solid_object(UUID_B, "B", false, false),
                solid_object(UUID_C, "C", false, false),
            ],
        )
        .expect("impact report");
    let report = &resp["report"];
    assert_eq!(report["mode"], "build");
    assert_eq!(report["ticket_state"], "approved_unconsumed");
    assert_eq!(report["approval_granted"], false);
    assert_eq!(report["requires_owner_decision"], false);
    assert_eq!(report["dependencies_read"], json!([UUID_A, UUID_B]));
    assert_eq!(report["read_only_dependencies"], json!([UUID_A]));
    assert_eq!(report["replacements"], json!([UUID_B]));
    assert_eq!(report["new_outputs"], json!(["new_box"]));
    assert_eq!(report["protected_unaffected"], json!([UUID_C]));
    assert_eq!(
        report["proposed_outputs"]
            .as_array()
            .expect("proposed_outputs")
            .len(),
        2
    );
}
