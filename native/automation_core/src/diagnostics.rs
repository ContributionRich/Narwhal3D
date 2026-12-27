//! Bounded public failure classes, never provider payloads/credentials or retry execution.
use serde_json::{Value, json};

pub fn annotate(mut value: Value) -> Value {
    let status = value.get("status").and_then(Value::as_str).unwrap_or("");
    if !matches!(
        status,
        "failed" | "transport_failed" | "timeout" | "cancelled" | "stale"
    ) {
        return value;
    }
    let code = value.get("code").and_then(Value::as_str).unwrap_or(status);
    let (category, recovery) = classify(code);
    value["diagnostic"] = json!({"category":category,"recovery":recovery,"automatic_retry":false});
    value
}
pub fn classify(code: &str) -> (&'static str, &'static str) {
    match code {
        "authoritative_identity_unavailable" | "authoritative_selection_unavailable" => {
            ("unavailable_evidence", "choose_document_only_scope")
        }
        "stale"
        | "stale_preconditions"
        | "box_context_stale"
        | "request_scope_changed"
        | "resume_document_changed"
        | "resume_document_context_mismatch"
        | "resume_document_fingerprint_required"
        | "resume_committed_object_missing"
        | "resume_current_read_required"
        | "stale_document_revision"
        | "stale_pin"
        | "stale_catalog_digest"
        | "modeling_scope_revision_changed"
        | "modeling_scope_revoked"
        | "modeling_scope_context_mismatch"
        | "turn_intent_changed" => ("stale_context", "refresh_scope"),
        "cancelled" => ("cancelled", "fresh_request"),
        "timeout" => ("timeout", "fresh_request"),
        "turn_budget"
        | "action_budget"
        | "context_budget"
        | "output_budget"
        | "token_budget"
        | "tool_result_budget"
        | "output_token_limit"
        | "normalized_output_limit"
        | "response_size_limit"
        | "tool_call_limit"
        | "pin_limit"
        | "modeling_scope_output_limit"
        | "scope_source_limit"
        | "scope_replacement_limit"
        | "scope_operation_limit" => ("policy_limit", "reduce_scope"),
        // Distinct from tool_call_limit: too many calls in ONE reply (split the
        // batch across replies) vs. one call's arguments too large (shrink them).
        "tool_argument_limit" => ("policy_limit", "reduce_arguments"),
        "tool_result_correlation" => ("result_correlation", "correct_result_ids"),
        "replayed_tool_call"
        | "proposal_call_replay"
        | "approval_replay"
        | "proposal_replay"
        | "box_approval_mismatch" => ("replay_rejected", "new_explicit_request"),
        "tools_not_authorized"
        | "context_not_authorized"
        | "approval_required"
        | "box_approval_required"
        | "resume_reads_not_authorized" => ("permission_denied", "request_consent"),
        "capsule_authority_forbidden"
        | "capsule_forbidden_field"
        | "tool_not_negotiated"
        | "modeling_scope_not_authorized"
        | "modeling_scope_source_denied"
        | "modeling_scope_replacement_denied"
        | "modeling_scope_operation_denied" => ("permission_denied", "correct_request"),
        "inspection_only" => ("permission_denied", "use_normal_turn"),
        "unsupported_tool"
        | "unsupported_response_block"
        | "unsupported_response_field"
        | "missing_reasoning_state"
        | "unsupported_finish_reason" => ("unsupported", "choose_supported_operation"),
        "invalid_json"
        | "invalid_response"
        | "invalid_arguments"
        | "invalid_tool_call"
        | "invalid_usage"
        | "empty_response"
        | "invalid_choices"
        | "inconsistent_finish_reason"
        | "truncated_response"
        | "refused_response"
        | "nonfinal_response" => ("provider_response", "fresh_request"),
        "transport_failed"
        | "http_error"
        | "transport_busy"
        | "invalid_utf8"
        | "response_too_large"
        | "response_read_limit" => ("transport", "check_provider"),
        _ => ("local_rejection", "correct_request"),
    }
}
/// UI-only projection; the host supplies lifecycle facts, never provider text.
pub fn activity(
    status: &str,
    modeling: bool,
    visual: bool,
    elapsed_ms: u64,
) -> Result<Value, &'static str> {
    if !matches!(
        status,
        "sending"
            | "awaiting_approval"
            | "awaiting_review"
            | "connected"
            | "error"
            | "cancelled"
            | "idle"
            | "disconnected"
    ) {
        return Err("invalid_activity_state");
    }
    let active = matches!(status, "sending" | "awaiting_approval" | "awaiting_review");
    let animated = status == "sending";
    let label = if !animated {
        if visual {
            "Approve image sharing"
        } else {
            "Waiting for your approval"
        }
    } else if modeling {
        "Building geometry"
    } else if visual {
        "Inspecting viewport"
    } else {
        "Waiting for model"
    };
    let seconds = elapsed_ms.min(86_400_000) / 1000;
    let elapsed = if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    };
    Ok(
        json!({"active":active,"animated":animated,"frame":(elapsed_ms/125)%8,
        "label":label,"elapsed":elapsed,"scope":"temporary_ui_not_chat_history"}),
    )
}

/// Only structural metadata enters this ring. Raw prompts, argument values,
/// provider bodies, endpoints, environment names/values and images never do.
#[derive(Default)]
pub struct Trace {
    events: std::collections::VecDeque<Value>,
    sequence: u64,
    omitted: u64,
    started: Option<std::time::Instant>,
}
fn operation(op: &str) -> bool {
    matches!(
        op,
        "begin"
            | "complete"
            | "results"
            | "stage_modeling"
            | "decide_modeling"
            | "consume_modeling"
            | "modeling_publication"
            | "external_modeling"
            | "decide_visual"
            | "external_visual"
            | "decide_external_visual"
            | "consume_external_visual"
            | "finish_external_visual"
            | "abort_external_visual"
            | "cancel"
            | "reset"
            | "compatible_short_reasoning"
            | "export_resume_capsule"
            | "resume_from_capsule"
            | "open_pinned_read"
            | "begin_pinned_read_page"
            | "commit_pinned_read_chunk"
            | "close_pinned_read"
            | "reconcile_resume_capsule"
            | "set_tool_subset"
            | "transcript_evidence"
            | "record_transcript_receipt"
            | "record_transcript_read"
            | "record_transcript_edit"
            | "record_transcript_undo"
            | "sync_transcript_context"
            | "export_transcript_history"
            | "reopen_transcript_history"
    )
}
fn safe_code(code: &str) -> &'static str {
    match code {
        "boolean_requires_airtight_solids" => "boolean_requires_airtight_solids",
        "curve_inspection_unavailable" => "curve_inspection_unavailable",
        "loft_input_report_unavailable" => "loft_input_report_unavailable",
        "loft_input_report_context_stale" => "loft_input_report_context_stale",
        "loft_input_report_stale" => "loft_input_report_stale",
        "loft_input_report_context_unavailable" => "loft_input_report_context_unavailable",
        "curve_not_found" => "curve_not_found",
        "proxy_only_shape_refused" => "proxy_only_shape_refused",
        "exact_curve_required" => "exact_curve_required",
        "invalid_loft_input_report_arguments" => "invalid_loft_input_report_arguments",
        "view_framing_unavailable" => "view_framing_unavailable",
        "truncated_response" => "truncated_response",
        "output_token_limit" => "output_token_limit",
        "invalid_modeling_step" => "invalid_modeling_step",
        "command_not_allowlisted" => "command_not_allowlisted",
        "unknown_command_option" => "unknown_command_option",
        "invalid_command_option_type" => "invalid_command_option_type",
        "invalid_command_option_value" => "invalid_command_option_value",
        "missing_command_option" => "missing_command_option",
        "missing_command_point" => "missing_command_point",
        "invalid_command_point" => "invalid_command_point",
        "unexpected_command_prompt" => "unexpected_command_prompt",
        "invalid_command_object_id" => "invalid_command_object_id",
        "duplicate_command_object" => "duplicate_command_object",
        "missing_command_object" => "missing_command_object",
        "command_exact_representation_required" => "command_exact_representation_required",
        "no_published_results" => "no_published_results",
        "unresolved_modeling_reference" => "unresolved_modeling_reference",
        "modeling_context_stale" => "modeling_context_stale",
        "modeling_approval_required" => "modeling_approval_required",
        "modeling_preparation_failed" => "modeling_preparation_failed",
        "modeling_publication_failed" => "modeling_publication_failed",
        "solid_validation_failed" => "solid_validation_failed",
        "modeling_planar_profile_unverified" => "modeling_planar_profile_unverified",
        "invalid_bevel_size" => "invalid_bevel_size",
        "bevel_edges_empty" => "bevel_edges_empty",
        "bevel_tangent_edges_not_selected" => "bevel_tangent_edges_not_selected",
        "bevel_edges_limit" => "bevel_edges_limit",
        "bevel_selected_edges_require_existing_source" => {
            "bevel_selected_edges_require_existing_source"
        }
        "unknown_bevel_edge_index" => "unknown_bevel_edge_index",
        "invalid_bevel_source_revision" => "invalid_bevel_source_revision",
        "stale_bevel_source_revision" => "stale_bevel_source_revision",
        "duplicate_bevel_edge" => "duplicate_bevel_edge",
        "modeling_bevel_recipe_unverified" => "modeling_bevel_recipe_unverified",
        "modeling_bevel_edges_unverified" => "modeling_bevel_edges_unverified",
        "modeling_bevel_analytic_surface_unverified" => {
            "modeling_bevel_analytic_surface_unverified"
        }
        "attributes_require_existing_replacement" => "attributes_require_existing_replacement",
        "create_layer_must_be_separate_batch" => "create_layer_must_be_separate_batch",
        "update_layer_must_be_separate_batch" => "update_layer_must_be_separate_batch",
        "invalid_layer_name" => "invalid_layer_name",
        "invalid_layer_id" => "invalid_layer_id",
        "invalid_current_layer_id" => "invalid_current_layer_id",
        "invalid_parent_id" => "invalid_parent_id",
        "duplicate_layer_id" => "duplicate_layer_id",
        "too_many_layers" => "too_many_layers",
        "layer_not_found" => "layer_not_found",
        "current_layer_not_found" => "current_layer_not_found",
        "empty_layer_update" => "empty_layer_update",
        "current_layer_cannot_be_hidden" => "current_layer_cannot_be_hidden",
        "current_layer_cannot_be_locked" => "current_layer_cannot_be_locked",
        "parent_layer_not_found" => "parent_layer_not_found",
        "parent_layer_locked" => "parent_layer_locked",
        "parent_layer_hidden" => "parent_layer_hidden",
        "parent_chain_broken" => "parent_chain_broken",
        "parent_cycle" => "parent_cycle",
        "layer_depth_limit" => "layer_depth_limit",
        "layer_limit_reached" => "layer_limit_reached",
        "duplicate_layer_name" => "duplicate_layer_name",
        "modeling_layer_unverified" => "modeling_layer_unverified",
        "create_group_must_be_separate_batch" => "create_group_must_be_separate_batch",
        "insert_block_must_be_separate_batch" => "insert_block_must_be_separate_batch",
        "create_block_must_be_separate_batch" => "create_block_must_be_separate_batch",
        "update_group_must_be_separate_batch" => "update_group_must_be_separate_batch",
        "ungroup_must_be_separate_batch" => "ungroup_must_be_separate_batch",
        "duplicate_group_member" => "duplicate_group_member",
        "conflicting_group_member" => "conflicting_group_member",
        "already_group_member" => "already_group_member",
        "not_group_member" => "not_group_member",
        "empty_group_update" => "empty_group_update",
        "invalid_group_id" => "invalid_group_id",
        "group_not_found" => "group_not_found",
        "group_empty" => "group_empty",
        "invalid_object_id" => "invalid_object_id",
        "group_member_limit" => "group_member_limit",
        "modeling_group_unverified" => "modeling_group_unverified",
        "group_member_unavailable" => "group_member_unavailable",
        "group_name_collision" => "group_name_collision",
        "group_table_limit" => "group_table_limit",
        "document_settings_must_be_separate_batch" => "document_settings_must_be_separate_batch",
        "unknown_unit_system" => "unknown_unit_system",
        "non_unit_placeholder" => "non_unit_placeholder",
        "custom_units_unsupported" => "custom_units_unsupported",
        "scale_geometry_required_on_unit_change" => "scale_geometry_required_on_unit_change",
        "scale_geometry_requires_unit_system" => "scale_geometry_requires_unit_system",
        "empty_document_settings_update" => "empty_document_settings_update",
        "invalid_absolute_tolerance" => "invalid_absolute_tolerance",
        "invalid_angle_tolerance" => "invalid_angle_tolerance",
        "invalid_relative_tolerance" => "invalid_relative_tolerance",
        "current_unit_scale_unavailable_for_scaling" => {
            "current_unit_scale_unavailable_for_scaling"
        }
        "modeling_document_settings_unverified" => "modeling_document_settings_unverified",
        "exact_master_scaling_failed" => "exact_master_scaling_failed",
        "viewport_sharing_declined" => "viewport_sharing_declined",
        "viewport_capture_unavailable" => "viewport_capture_unavailable",
        "viewport_image_budget" => "viewport_image_budget",
        "visual_context_stale" => "visual_context_stale",
        "visual_expired" => "visual_expired",
        "visual_cancelled" => "visual_cancelled",
        "invalid_viewport_image" => "invalid_viewport_image",
        "tool_result_budget" => "tool_result_budget",
        "tool_not_negotiated" => "tool_not_negotiated",
        "stale_catalog_digest" => "stale_catalog_digest",
        "unknown_tool_name" => "unknown_tool_name",
        "duplicate_tool_name" => "duplicate_tool_name",
        "tool_subset_limit" => "tool_subset_limit",
        "context_budget" => "context_budget",
        "turn_budget" => "turn_budget",
        "action_budget" => "action_budget",
        "invalid_json" => "invalid_json",
        "unsupported_tool" => "unsupported_tool",
        "http_error" => "http_error",
        "transport_failed" => "transport_failed",
        "transport_busy" => "transport_busy",
        "timeout" => "timeout",
        "cancelled" => "cancelled",
        "stale" => "stale",
        "replayed_tool_call" => "replayed_tool_call",
        "resume_document_changed" => "resume_document_changed",
        "resume_document_context_mismatch" => "resume_document_context_mismatch",
        "resume_document_fingerprint_required" => "resume_document_fingerprint_required",
        "resume_committed_object_missing" => "resume_committed_object_missing",
        "resume_current_read_required" => "resume_current_read_required",
        "resume_reads_not_authorized" => "resume_reads_not_authorized",
        "capsule_forbidden_field" => "capsule_forbidden_field",
        "capsule_authority_forbidden" => "capsule_authority_forbidden",
        "reconcile_invalid_observation" => "reconcile_invalid_observation",
        "reconcile_invalid_baseline" => "reconcile_invalid_baseline",
        "reconcile_budget_invalid" => "reconcile_budget_invalid",
        "reconcile_report_size_budget" => "reconcile_report_size_budget",
        "invalid_reconciliation_arguments" => "invalid_reconciliation_arguments",
        _ => "local_rejection",
    }
}
pub struct RequestSummary(Value);
pub fn request_summary(input: &Value) -> RequestSummary {
    let mut out = json!({});
    if let Some(enabled) = input["enabled"].as_bool() {
        out["enabled"] = json!(enabled);
    }
    for field in ["timeout_ms", "max_tokens"] {
        if let Some(n) = input[field].as_u64() {
            out[field] = json!(n.min(1_000_000));
        }
    }
    if let Some(text) = input["text"].as_str() {
        out["prompt_bytes"] = json!(text.len());
    }
    if let Some(raw) = input["raw"].as_str() {
        out["response_bytes"] = json!(raw.len());
    }
    if let Some(results) = input["results"].as_array() {
        out["results"] = json!(
            results
                .iter()
                .take(4)
                .map(|r| json!({"is_error":r["is_error"]==true,
            "object_count":r["output"]["objects"].as_array().map(Vec::len),
            "code":r["output"]["code"].as_str().map(safe_code)}))
                .collect::<Vec<_>>()
        );
    }
    if let Some(steps) = input["batch"]["steps"].as_array() {
        out["step_count"] = json!(steps.len());
    }
    if input["output"].is_object() {
        out["publication"] = json!({"applied":input["output"]["applied"].as_bool(),
            "is_error":input["is_error"]==true,"object_count":input["output"]["objects"].as_array().map(Vec::len),
            "code":input["output"]["code"].as_str().map(safe_code),
            "reason":input["output"]["reason"].as_str().map(safe_code)});
    }
    RequestSummary(out)
}
impl Trace {
    pub fn record(
        &mut self,
        op: &str,
        request: RequestSummary,
        result: &Result<Value, &'static str>,
    ) {
        if !operation(op) {
            return;
        }
        let started = *self.started.get_or_insert_with(std::time::Instant::now);
        self.sequence += 1;
        let response = match result {
            Err(code) => json!({"error":safe_code(code),"category":classify(code).0}),
            Ok(value) => {
                let status = match value["status"].as_str().unwrap_or("") {
                    "ready" => "ready",
                    "tool_calls" => "tool_calls",
                    "retryable_provider_limit" => "retryable_provider_limit",
                    "completed" => "completed",
                    "failed" => "failed",
                    "transport_failed" => "transport_failed",
                    "timeout" => "timeout",
                    "cancelled" => "cancelled",
                    "stale" => "stale",
                    "reset" => "reset",
                    "tool_results_recorded" => "tool_results_recorded",
                    "modeling_recorded" => "modeling_recorded",
                    "modeling_approved" => "modeling_approved",
                    "modeling_review_required" => "modeling_review_required",
                    "modeling_consumed" => "modeling_consumed",
                    "modeling_rejected" => "modeling_rejected",
                    "visual_decision" => "visual_decision",
                    "compatible_short_reasoning" => "compatible_short_reasoning",
                    "resume_capsule" => "resume_capsule",
                    "resumed" => "resumed",
                    "resume_reconciliation_report" => "resume_reconciliation_report",
                    "transcript_receipt_recorded" => "transcript_receipt_recorded",
                    "transcript_read_recorded" => "transcript_read_recorded",
                    "transcript_edit_recorded" => "transcript_edit_recorded",
                    "transcript_undo_recorded" => "transcript_undo_recorded",
                    "transcript_context_synced" => "transcript_context_synced",
                    "transcript_history" => "transcript_history",
                    "transcript_history_reopened" => "transcript_history_reopened",
                    _ => "other",
                };
                let calls = value["response"]["tool_calls"].as_array();
                let tools=calls.into_iter().flatten().take(4).map(|c|{
                    let name=c["name"].as_str().unwrap_or("");
                    let name=if crate::catalog::definitions().iter().any(|t|t.name==name) {name} else {"unsupported"};
                    json!({"name":name,"argument_bytes":serde_json::to_vec(&c["arguments"]).map(|v|v.len()).unwrap_or(0)})
                }).collect::<Vec<_>>();
                json!({"status":status,"code":value["code"].as_str().map(safe_code),"tools":tools,
                    "output_tokens":value["response"]["output_tokens"].as_u64(),
                    "reply_text_bytes":value["response"]["text"].as_str().map(str::len)})
            }
        };
        self.events.push_back(json!({"sequence":self.sequence,"elapsed_ms":started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            "operation":op,"request":request.0,"response":response}));
        while self.events.len() > 32 || serde_json::to_vec(&self.events).unwrap().len() > 16_000 {
            self.events.pop_front();
            self.omitted += 1;
        }
    }
    pub fn snapshot(&self) -> Value {
        json!({"schema":"narwhal.ai.diagnostics.v1","privacy":"Structural metadata only: no prompts, reply text, argument values, credentials, endpoints, images or document contents.",
            "omitted_events":self.omitted,"events":self.events})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activity_animates_only_real_work_and_stops_on_terminal_states() {
        let first = activity("sending", false, false, 0).unwrap();
        let next = activity("sending", false, false, 125).unwrap();
        assert_eq!(first["label"], "Waiting for model");
        assert_ne!(first["frame"], next["frame"]);
        assert_eq!(
            activity("sending", true, false, 65_000).unwrap()["label"],
            "Building geometry"
        );
        assert_eq!(
            activity("sending", false, true, 0).unwrap()["label"],
            "Inspecting viewport"
        );
        let review = activity("awaiting_approval", false, true, 65_000).unwrap();
        assert_eq!(review["animated"], false);
        assert_eq!(review["label"], "Approve image sharing");
        assert_eq!(review["elapsed"], "1m 05s");
        for status in ["connected", "error", "cancelled", "idle", "disconnected"] {
            assert_eq!(activity(status, false, false, 0).unwrap()["active"], false);
        }
        assert!(activity("private invalid state", false, false, 0).is_err());
    }
    #[test]
    fn diagnostics_keep_useful_structure_but_never_payloads_or_secrets() {
        let secret = "PRIVATE_PROMPT_KEY_IMAGE_PATH_CANARY";
        let input = json!({"text":secret,"raw":secret,"credential_env":secret,"headers":{"Authorization":secret},
            "binding":{"config":{"endpoint":secret,"model":secret}},"timeout_ms":300000,"max_tokens":8192,
            "results":[{"is_error":true,"output":{"code":secret,"reason":secret,"data":secret}}]});
        let output = Ok(
            json!({"status":"tool_calls","response":{"text":secret,"output_tokens":12,"tool_calls":[
            {"name":"narwhal_model","arguments":{"label":secret,"steps":[{"name":secret}]}},
            {"name":secret,"arguments":{"path":secret}}]}}),
        );
        let mut trace = Trace::default();
        trace.record("complete", request_summary(&input), &output);
        let text = trace.snapshot().to_string();
        assert!(!text.contains(secret));
        assert!(text.contains("narwhal_model"));
        assert!(text.contains("response_bytes"));
        assert!(text.contains("argument_bytes"));
        assert!(text.contains("local_rejection"));
    }
    #[test]
    fn diagnostics_are_bounded_and_idle_polling_cannot_evict_failures() {
        let mut trace = Trace::default();
        trace.record("complete", request_summary(&json!({})), &Err("timeout"));
        for _ in 0..100 {
            trace.record(
                "poll",
                request_summary(&json!({})),
                &Ok(json!({"status":"idle"})),
            );
        }
        assert_eq!(trace.snapshot()["events"].as_array().unwrap().len(), 1);
        for _ in 0..100 {
            trace.record(
                "begin",
                request_summary(&json!({"text":"not retained"})),
                &Ok(json!({"status":"ready"})),
            );
        }
        let out = trace.snapshot();
        assert!(out["events"].as_array().unwrap().len() <= 32);
        assert!(out["omitted_events"].as_u64().unwrap() > 0);
        assert!(out.to_string().len() < 17_000);
        assert!(!out.to_string().contains("not retained"));
    }
    #[test]
    fn public_categories_are_distinct_and_never_auto_retry() {
        assert_eq!(classify("context_budget").0, "policy_limit");
        assert_eq!(classify("invalid_json").0, "provider_response");
        assert_eq!(classify("stale").0, "stale_context");
        assert_eq!(classify("unsupported_tool").0, "unsupported");
        assert_eq!(classify("tool_result_correlation").1, "correct_result_ids");
        assert_eq!(
            annotate(json!({"status":"timeout"}))["diagnostic"]["automatic_retry"],
            false
        );
    }
}
