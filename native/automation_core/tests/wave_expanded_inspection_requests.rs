//! Integration tests for Issue #660: inspection-only conversational turns
//! incapable of staging document, selection, viewport, capture, or export
//! effects even in Build mode.
//!
//! Uses independent literals against the public `Conversation` API and the
//! `narwhal_workflow_json` C ABI boundary.

use narwhal_automation::{
    conversation::{Binding, Config, Conversation, Token},
    inspection_requests::{ToolEffectClass, TurnIntent, classify_tool},
    modeling::{Context as ModelingContext, Mode},
    narwhal_workflow_json,
    provider::{Provider, ToolResult},
};
use serde_json::{Value, json};

const UUID_A: &str = "00000000-0000-0000-0000-00000000000a";
const UUID_B: &str = "00000000-0000-0000-0000-00000000000b";

fn binding(doc: &str, allow_reads: bool, include_selection: bool) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture-model".into(),
            endpoint: "http://127.0.0.1:1234/v1".into(),
            credential_env: "NARWHAL_TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection,
        },
        document_context: doc.into(),
        allow_reads,
    }
}

fn modeling_context(doc: &str, fingerprint_char: &str, undo_serial: u64) -> ModelingContext {
    ModelingContext {
        document_session: doc.into(),
        fingerprint: fingerprint_char.repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial: undo_serial,
    }
}

fn valid_cylinder_args() -> Value {
    json!({
        "label": "cylinder_part",
        "steps": [{
            "id": "cyl",
            "name": "Cylinder",
            "publish": true,
            "replace": null,
            "action": {
                "op": "cylinder",
                "center": [0.0, 0.0, 0.0],
                "radius": 5.0,
                "height": 20.0
            }
        }]
    })
}

fn openai_tool_reply(calls: &[(&str, &str, Value)]) -> String {
    let tool_calls: Vec<Value> = calls
        .iter()
        .map(|(id, name, args)| {
            json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": args.to_string()
                }
            })
        })
        .collect();
    json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": tool_calls
            }
        }]
    })
    .to_string()
}

fn token_from(ready: &Value) -> Token {
    serde_json::from_value(ready["token"].clone()).expect("valid token")
}

fn ffi_exchange(handle: u64, payload: &Value) -> Value {
    let input = serde_json::to_vec(payload).expect("serialize payload");
    let mut out = vec![0u8; 524_288];
    // SAFETY: `input` and `out` are distinct valid buffers with accurate lengths.
    let written = unsafe {
        narwhal_workflow_json(
            handle,
            input.as_ptr(),
            input.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert!(written > 0, "expected positive FFI response bytes");
    serde_json::from_slice(&out[..written as usize]).expect("valid JSON response")
}

#[test]
fn inspect_mixed_turn_allows_exact_read_and_refuses_build_mode_cylinder() {
    let b = binding("doc-r1", true, true);
    let mut conv = Conversation::new(1, b.clone()).unwrap();
    // Enable Build mode first to prove Build never overrides TurnIntent::Inspect.
    let mode = conv.modeling_mode(Mode::Build).unwrap();
    assert_eq!(mode["mode"], "build");

    let ready = conv
        .begin_with_intent(
            b.clone(),
            Some("Inspect part A and do not change anything".into()),
            Value::Null,
            30_000,
            4096,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["turn_intent"], "inspect");

    // Provider request must offer ONLY read-only agent tools: the API12 catalog
    // has 18, and the bounded default envelope omits the subset-only
    // narwhal_capabilities and narwhal_operations (#881 + aidr, one list).
    let offered_tools = ready["body"]["tools"].as_array().unwrap();
    assert_eq!(offered_tools.len(), 16);
    let offered_names: Vec<&str> = offered_tools
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert!(offered_names.contains(&"narwhal_inspect"));
    assert!(offered_names.contains(&"narwhal_measure"));
    assert!(offered_names.contains(&"narwhal_curve_samples"));
    assert!(offered_names.contains(&"narwhal_compare_curves"));
    for forbidden in [
        "narwhal_model",
        "narwhal_frame",
        "narwhal_view",
        "narwhal_capture_view",
        "narwhal_export",
    ] {
        assert!(
            !offered_names.contains(&forbidden),
            "inspect turn must not offer {forbidden}"
        );
    }

    let token = token_from(&ready);
    // Provider ignores offered subset and returns a mixed turn: exact read + Build-mode cylinder.
    let raw = openai_tool_reply(&[
        (
            "call_inspect_1",
            "narwhal_inspect",
            json!({"object_id": UUID_A}),
        ),
        ("call_model_1", "narwhal_model", valid_cylinder_args()),
    ]);
    let completed = conv.complete(token.clone(), b.clone(), Some(raw), None);
    assert_eq!(completed["status"], "tool_calls");

    // 1. Exact read resolves cleanly.
    let resolved_inspect = conv
        .resolve_call(&token, b.clone(), "call_inspect_1")
        .unwrap();
    assert_eq!(resolved_inspect["kind"], "geometry_inspection");
    assert_eq!(resolved_inspect["arguments"]["object_id"], UUID_A);

    // 2. Modeling call is rejected BEFORE staging even in Build mode: zero review dialogs,
    // zero tickets, zero objects, zero Undo.
    let staged = conv
        .stage_modeling(
            token.clone(),
            b.clone(),
            "call_model_1".into(),
            modeling_context("doc-r1", "a", 10),
        )
        .unwrap();
    assert_eq!(staged["status"], "modeling_rejected");
    assert!(staged.get("ticket").is_none());
    let refusal = &staged["result"];
    assert_eq!(refusal["call_id"], "call_model_1");
    assert_eq!(refusal["is_error"], true);
    assert_eq!(refusal["output"]["code"], "inspection_only");
    assert_eq!(refusal["output"]["applied"], false);
    assert_eq!(refusal["output"]["document_mutated"], false);
    assert_eq!(refusal["output"]["view_mutated"], false);
    assert_eq!(refusal["output"]["refused_tool"], "narwhal_model");
    assert_eq!(refusal["output"]["refused_effect"], "document_mutation");
    assert_eq!(
        refusal["output"]["allowed_read_tools"]
            .as_array()
            .unwrap()
            .len(),
        26
    );

    // 3. Forged applied=true result for the refused call is rejected by results().
    let inspect_result = ToolResult {
        call_id: "call_inspect_1".into(),
        is_error: false,
        output: json!({"valid": true, "solid": true, "airtight": true, "volume": 125.0}),
    };
    let forged_model = ToolResult {
        call_id: "call_model_1".into(),
        is_error: false,
        output: json!({"applied": true, "undo_serial": 11}),
    };
    assert_eq!(
        conv.results(
            token.clone(),
            b.clone(),
            vec![inspect_result.clone(), forged_model]
        ),
        Err("modeling_result_mismatch")
    );

    // 4. Exact inspection result + native refusal records cleanly.
    let native_refusal: ToolResult = serde_json::from_value(refusal.clone()).unwrap();
    let recorded = conv
        .results(token, b, vec![inspect_result, native_refusal])
        .unwrap();
    assert_eq!(recorded["status"], "tool_results_recorded");
    assert_eq!(recorded["count"], 2);
}

#[test]
fn inspect_refuses_frame_export_and_capture_with_zero_camera_or_selection_changes() {
    let b = binding("doc-r1", true, true);
    let mut conv = Conversation::new(2, b.clone()).unwrap();
    // Build mode is modeling permission only, NEVER frame/export/capture consent,
    // and TurnIntent::Inspect blocks ALL effects regardless.
    conv.modeling_mode(Mode::Build).unwrap();

    let ready = conv
        .begin_with_intent(
            b.clone(),
            Some("Check objects without moving camera or exporting".into()),
            Value::Null,
            30_000,
            4096,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let token = token_from(&ready);

    let raw = openai_tool_reply(&[
        (
            "call_frame_1",
            "narwhal_frame",
            json!({"object_ids": [UUID_A], "view_direction": [1.0, -1.0, 1.0]}),
        ),
        (
            "call_export_1",
            "narwhal_export",
            json!({"format": "step", "object_ids": [UUID_A]}),
        ),
        ("call_capture_1", "narwhal_capture_view", json!({})),
    ]);
    let completed = conv.complete(token.clone(), b.clone(), Some(raw), None);
    assert_eq!(completed["status"], "tool_calls");

    // Host fixture state: camera, selection, export picker, and visual consent counters.
    let mut camera_changed = false;
    let mut selection_changed = false;
    let mut export_picker_opened = false;
    let mut visual_consent_opened = false;

    // 1. Frame call fixture (concrete producer mutation target: if narwhal_frame is
    // misclassified as read-only metadata, resolve_call returns kind="frame_objects"
    // and these camera/selection unchanged assertions MUST go RED).
    let frame_plan = conv
        .resolve_call(&token, b.clone(), "call_frame_1")
        .unwrap();
    if frame_plan["kind"] == "frame_objects" {
        selection_changed = true;
        camera_changed = true;
    }
    assert!(
        !camera_changed,
        "camera must remain unchanged on inspect turn"
    );
    assert!(
        !selection_changed,
        "selection must remain unchanged on inspect turn"
    );
    assert_eq!(frame_plan["kind"], "result");
    assert_eq!(frame_plan["is_error"], true);
    assert_eq!(frame_plan["output"]["code"], "inspection_only");
    assert_eq!(frame_plan["output"]["refused_tool"], "narwhal_frame");
    assert_eq!(frame_plan["output"]["refused_effect"], "viewport_effect");
    assert_eq!(frame_plan["output"]["view_mutated"], false);
    assert_eq!(
        classify_tool("narwhal_frame"),
        Some(ToolEffectClass::ViewportEffect)
    );

    // 2. Export call refused before file picker.
    let export_plan = conv
        .resolve_call(&token, b.clone(), "call_export_1")
        .unwrap();
    if export_plan["kind"] == "local_export" {
        export_picker_opened = true;
    }
    assert!(!export_picker_opened);
    assert_eq!(export_plan["kind"], "result");
    assert_eq!(export_plan["output"]["code"], "inspection_only");
    assert_eq!(export_plan["output"]["refused_effect"], "file_export");
    assert_eq!(
        conv.consume_export(token.clone(), b.clone(), "call_export_1".into()),
        Err("inspection_only")
    );

    // 3. Viewport capture call refused before consent dialog.
    let capture_plan = conv
        .resolve_call(&token, b.clone(), "call_capture_1")
        .unwrap();
    if capture_plan["kind"] == "viewport_capture" {
        visual_consent_opened = true;
    }
    assert!(!visual_consent_opened);
    assert_eq!(capture_plan["kind"], "result");
    assert_eq!(capture_plan["output"]["code"], "inspection_only");
    assert_eq!(capture_plan["output"]["refused_effect"], "visual_capture");
    assert_eq!(
        conv.decide_visual(token, b, "call_capture_1".into(), true),
        Err("inspection_only")
    );
}

#[test]
fn normal_turn_retains_existing_behavior() {
    let b = binding("doc-r1", true, true);
    let mut conv = Conversation::new(3, b.clone()).unwrap();
    let ready = conv
        .begin(
            b.clone(),
            Some("Build and frame cylinder".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    assert_eq!(ready["turn_intent"], "normal");
    assert_eq!(ready["body"]["tools"].as_array().unwrap().len(), 24);

    let token = token_from(&ready);
    let raw = openai_tool_reply(&[
        ("c_model", "narwhal_model", valid_cylinder_args()),
        ("c_frame", "narwhal_frame", json!({"object_ids": [UUID_A]})),
        (
            "c_export",
            "narwhal_export",
            json!({"format": "step", "object_ids": [UUID_A]}),
        ),
        ("c_capture", "narwhal_capture_view", json!({})),
    ]);
    let completed = conv.complete(token.clone(), b.clone(), Some(raw), None);
    assert_eq!(completed["status"], "tool_calls");

    assert_eq!(
        conv.resolve_call(&token, b.clone(), "c_model").unwrap()["kind"],
        "modeling_batch"
    );
    assert_eq!(
        conv.resolve_call(&token, b.clone(), "c_frame").unwrap()["kind"],
        "frame_objects"
    );
    assert_eq!(
        conv.resolve_call(&token, b.clone(), "c_export").unwrap()["kind"],
        "local_export"
    );
    assert_eq!(
        conv.resolve_call(&token, b.clone(), "c_capture").unwrap()["kind"],
        "viewport_capture"
    );

    // Review mode stages approval as before.
    let staged = conv
        .stage_modeling(
            token,
            b,
            "c_model".into(),
            modeling_context("doc-r1", "a", 1),
        )
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
}

#[test]
fn inspect_requires_read_consent_and_permits_measure_and_curve_samples() {
    // 1. Without read consent, Inspect offers zero tools and rejects tool calls.
    let denied = binding("doc-r1", false, true);
    let mut conv_denied = Conversation::new(4, denied.clone()).unwrap();
    let ready_denied = conv_denied
        .begin_with_intent(
            denied.clone(),
            Some("Inspect A".into()),
            Value::Null,
            30_000,
            4096,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    assert!(
        ready_denied["body"].get("tools").is_none()
            || ready_denied["body"]["tools"]
                .as_array()
                .is_some_and(Vec::is_empty)
    );
    let token_denied = token_from(&ready_denied);
    let raw_denied = openai_tool_reply(&[(
        "call_denied",
        "narwhal_inspect",
        json!({"object_id": UUID_A}),
    )]);
    let outcome = conv_denied.complete(token_denied, denied, Some(raw_denied), None);
    assert_eq!(outcome["status"], "failed");
    assert_eq!(outcome["code"], "tools_not_authorized");

    // 2. With read consent, inspect, measure, curve_samples, and compare_curves succeed.
    let allowed = binding("doc-r1", true, true);
    let mut conv = Conversation::new(5, allowed.clone()).unwrap();
    let ready = conv
        .begin_with_intent(
            allowed.clone(),
            Some("Inspect, measure, and sample curves".into()),
            Value::Null,
            30_000,
            4096,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let token = token_from(&ready);
    let raw = openai_tool_reply(&[
        ("c_inspect", "narwhal_inspect", json!({"object_id": UUID_A})),
        (
            "c_measure",
            "narwhal_measure",
            json!({"left": UUID_A, "right": UUID_B}),
        ),
        (
            "c_samples",
            "narwhal_curve_samples",
            json!({"object_id": UUID_A, "sample_count": 24, "from_fraction": 0.0, "to_fraction": 1.0}),
        ),
        (
            "c_compare",
            "narwhal_compare_curves",
            json!({"left": UUID_A, "right": UUID_B, "sample_count": 24}),
        ),
    ]);
    let completed = conv.complete(token.clone(), allowed.clone(), Some(raw), None);
    assert_eq!(completed["status"], "tool_calls");
    assert_eq!(
        conv.resolve_call(&token, allowed.clone(), "c_inspect")
            .unwrap()["kind"],
        "geometry_inspection"
    );
    assert_eq!(
        conv.resolve_call(&token, allowed.clone(), "c_measure")
            .unwrap()["kind"],
        "geometry_measurement"
    );
    assert_eq!(
        conv.resolve_call(&token, allowed.clone(), "c_samples")
            .unwrap()["kind"],
        "curve_samples"
    );
    assert_eq!(
        conv.resolve_call(&token, allowed, "c_compare").unwrap()["kind"],
        "curve_comparison"
    );
}

#[test]
fn changing_intent_while_in_flight_invalidates_old_request_not_upgrades_authority() {
    let b = binding("doc-r1", true, true);
    let mut conv = Conversation::new(6, b.clone()).unwrap();

    // Case A: Request is pending HTTP completion under Inspect; switching to Normal
    // invalidates the old request so its late reply is stale (never upgraded).
    let ready = conv
        .begin_with_intent(
            b.clone(),
            Some("Inspect only".into()),
            Value::Null,
            30_000,
            4096,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let old_token = token_from(&ready);
    let switched = conv.set_turn_intent(TurnIntent::Normal).unwrap();
    assert_eq!(switched["status"], "turn_intent");
    assert_eq!(switched["intent"], "normal");
    assert_eq!(switched["invalidated"], true);
    assert_eq!(switched["generation"], old_token.generation + 1);

    let late_raw = openai_tool_reply(&[("c_late_model", "narwhal_model", valid_cylinder_args())]);
    let late_outcome = conv.complete(old_token, b.clone(), Some(late_raw), None);
    assert_eq!(late_outcome["status"], "stale");

    // Case B: Continuation attempt cannot upgrade an active Inspect turn to Normal.
    let inspect_ready = conv
        .begin_with_intent(
            b.clone(),
            Some("Inspect A".into()),
            Value::Null,
            30_000,
            4096,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let tok = token_from(&inspect_ready);
    let raw = openai_tool_reply(&[(
        "c_insp_cont",
        "narwhal_inspect",
        json!({"object_id": UUID_A}),
    )]);
    assert_eq!(
        conv.complete(tok.clone(), b.clone(), Some(raw), None)["status"],
        "tool_calls"
    );
    conv.results(
        tok,
        b.clone(),
        vec![ToolResult {
            call_id: "c_insp_cont".into(),
            is_error: false,
            output: json!({"valid": true}),
        }],
    )
    .unwrap();
    assert_eq!(
        conv.begin_with_intent(
            b.clone(),
            None,
            Value::Null,
            30_000,
            4096,
            Some(TurnIntent::Normal),
        ),
        Err("turn_intent_changed")
    );

    // Case C: Pending tool calls under Inspect invalidated if intent switches before resolution.
    let inspect_ready2 = conv
        .begin_with_intent(
            b.clone(),
            Some("Inspect again".into()),
            Value::Null,
            30_000,
            4096,
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let tok2 = token_from(&inspect_ready2);
    let raw2 = openai_tool_reply(&[("c_insp_2", "narwhal_inspect", json!({"object_id": UUID_A}))]);
    assert_eq!(
        conv.complete(tok2.clone(), b.clone(), Some(raw2), None)["status"],
        "tool_calls"
    );
    let switched2 = conv.set_turn_intent(TurnIntent::Normal).unwrap();
    assert_eq!(switched2["invalidated"], true);
    assert_eq!(
        conv.resolve_call(&tok2, b, "c_insp_2"),
        Err("no_pending_tools")
    );
}

#[test]
fn ffi_dispatch_strict_validation_lifecycle_controls_and_capsule_isolation() {
    let b1 = binding("doc-r1", true, true);
    let b2 = binding("doc-r2", true, true);

    let created = ffi_exchange(0, &json!({"op": "create", "binding": b1}));
    assert_eq!(created["status"], "created");
    let handle = created["handle"].as_u64().unwrap();

    // Strict invalid/unknown intent fields rejected.
    let bad_intent = ffi_exchange(
        handle,
        &json!({"op": "turn_intent", "intent": "mutate_all"}),
    );
    assert_eq!(bad_intent["status"], "failed");
    assert_eq!(bad_intent["code"], "invalid_request");

    let extra_field = ffi_exchange(
        handle,
        &json!({"op": "turn_intent", "intent": "inspect", "override_build": true}),
    );
    assert_eq!(extra_field["status"], "failed");
    assert_eq!(extra_field["code"], "invalid_request");

    // Set trusted local intent via FFI.
    let set_resp = ffi_exchange(handle, &json!({"op": "turn_intent", "intent": "inspect"}));
    assert_eq!(set_resp["status"], "turn_intent");
    assert_eq!(set_resp["intent"], "inspect");
    assert_eq!(set_resp["allowed_tools"].as_array().unwrap().len(), 26);
    assert_eq!(set_resp["refused_effects"].as_array().unwrap().len(), 4);

    // State reflects active intent.
    let state = ffi_exchange(handle, &json!({"op": "state"}));
    assert_eq!(state["turn_intent"], "inspect");
    assert_eq!(state["active_turn_intent"], "inspect");

    // Stale document context (doc-r1 -> doc-r2) refuses completion as stale.
    let ready = ffi_exchange(
        handle,
        &json!({
            "op": "begin",
            "binding": b1,
            "text": "Inspect A",
            "context": null,
            "timeout_ms": 30000,
            "max_tokens": 4096,
            "intent": "inspect"
        }),
    );
    assert_eq!(ready["status"], "ready");
    let tok = ready["token"].clone();
    let stale_complete = ffi_exchange(
        handle,
        &json!({
            "op": "complete",
            "token": tok,
            "binding": b2,
            "raw": openai_tool_reply(&[("c_stale", "narwhal_inspect", json!({"object_id": UUID_A}))]),
            "failure": null
        }),
    );
    assert_eq!(stale_complete["status"], "stale");

    // Cancel clears pending request so late completion is stale.
    let ready2 = ffi_exchange(
        handle,
        &json!({
            "op": "begin",
            "binding": b2,
            "text": "Inspect A after doc change",
            "context": null,
            "timeout_ms": 30000,
            "max_tokens": 4096,
            "intent": "inspect"
        }),
    );
    let tok2 = ready2["token"].clone();
    let cancelled = ffi_exchange(handle, &json!({"op": "cancel"}));
    assert_eq!(cancelled["status"], "cancelled");
    let after_cancel = ffi_exchange(
        handle,
        &json!({
            "op": "complete",
            "token": tok2,
            "binding": b2,
            "raw": openai_tool_reply(&[("c_cancel", "narwhal_inspect", json!({"object_id": UUID_A}))]),
            "failure": null
        }),
    );
    assert_eq!(after_cancel["status"], "stale");

    // Duplicate/replayed call_id is refused with replayed_tool_call.
    let ready3 = ffi_exchange(
        handle,
        &json!({
            "op": "begin",
            "binding": b2,
            "text": "Inspect A once",
            "context": null,
            "timeout_ms": 30000,
            "max_tokens": 4096,
            "intent": "inspect"
        }),
    );
    let tok3 = ready3["token"].clone();
    let raw_once =
        openai_tool_reply(&[("c_dup_1", "narwhal_inspect", json!({"object_id": UUID_A}))]);
    let comp3 = ffi_exchange(
        handle,
        &json!({
            "op": "complete",
            "token": tok3,
            "binding": b2,
            "raw": raw_once,
            "failure": null
        }),
    );
    assert_eq!(comp3["status"], "tool_calls");
    let rec3 = ffi_exchange(
        handle,
        &json!({
            "op": "results",
            "token": tok3,
            "binding": b2,
            "results": [{"call_id": "c_dup_1", "is_error": false, "output": {"valid": true}}]
        }),
    );
    assert_eq!(rec3["status"], "tool_results_recorded");

    // Same call_id replayed in next turn is rejected.
    let ready4 = ffi_exchange(
        handle,
        &json!({
            "op": "begin",
            "binding": b2,
            "text": null,
            "context": null,
            "timeout_ms": 30000,
            "max_tokens": 4096
        }),
    );
    let tok4 = ready4["token"].clone();
    let replay_comp = ffi_exchange(
        handle,
        &json!({
            "op": "complete",
            "token": tok4,
            "binding": b2,
            "raw": raw_once,
            "failure": null
        }),
    );
    assert_eq!(replay_comp["status"], "failed");
    assert_eq!(replay_comp["code"], "replayed_tool_call");

    // Export resume capsule and resume into a fresh session: zero authority carried,
    // and Inspect intent still refuses Build-mode modeling.
    let exported = ffi_exchange(
        handle,
        &json!({
            "op": "export_resume_capsule",
            "document_fingerprint": "b".repeat(64),
            "units": "Millimeters",
            "undo_top_serial": 1
        }),
    );
    assert_eq!(exported["status"], "resume_capsule");
    assert_eq!(exported["authority_carried"], false);
    let capsule_json = exported["capsule_json"].as_str().unwrap().to_owned();

    // Close old session; old handle cannot receive completions (replaced session).
    let closed = ffi_exchange(handle, &json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
    let dead_state = ffi_exchange(handle, &json!({"op": "state"}));
    assert_eq!(dead_state["status"], "failed");
    assert_eq!(dead_state["code"], "unknown_session");

    // New session resumes capsule and enforces Inspect intent.
    let created2 = ffi_exchange(0, &json!({"op": "create", "binding": b2}));
    let handle2 = created2["handle"].as_u64().unwrap();
    let resumed = ffi_exchange(
        handle2,
        &json!({
            "op": "resume_from_capsule",
            "binding": b2,
            "capsule_json": capsule_json,
            "current": {
                "document_context": "doc-r2",
                "document_fingerprint": "b".repeat(64),
                "units": "Millimeters",
                "undo_top_serial": 1,
                "existing_object_ids": [],
                "current_read_verified": true
            }
        }),
    );
    assert_eq!(resumed["status"], "resumed");
    assert_eq!(resumed["authority_carried"], false);
    assert_eq!(resumed["modeling_mode"], "review");
    let closed2 = ffi_exchange(handle2, &json!({"op": "close"}));
    assert_eq!(closed2["status"], "closed");
}

/// aidr merge regression: an explicit negotiated subset is narrowed, never
/// widened, by the trusted Inspect intent; the pin admits no effectful tool.
#[test]
fn inspect_intent_narrows_explicit_subset_and_its_pin() {
    let b = binding("doc-subset", true, true);
    let mut conv = Conversation::new(9, b.clone()).unwrap();
    let ready = conv
        .begin_with_options(
            b.clone(),
            Some("inspect only".into()),
            Value::Null,
            30_000,
            4096,
            narwhal_automation::schema_sessions::TurnSchemaRequest {
                tool_subset: Some(vec![
                    "narwhal_inspect".into(),
                    "narwhal_model".into(),
                    "narwhal_frame".into(),
                ]),
                expected_catalog_digest: None,
            },
            Some(TurnIntent::Inspect),
        )
        .unwrap();
    let names: Vec<&str> = ready["body"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["narwhal_inspect"]);
    assert_eq!(ready["schema_session"]["tool_count"], json!(1));
    assert_eq!(
        ready["schema_session"]["allowed_tools"],
        json!(["narwhal_inspect"])
    );
}
