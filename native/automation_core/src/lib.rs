//! Native CAD conversation backend. No HTTP, Blender, command or kernel access.
pub mod actions;
pub mod ai_selection;
pub mod ai_view;
pub mod allowlisted_commands;
pub mod approval_lifecycle;
pub mod bevel_edges;
pub mod box_action;
pub mod candidate_workspace;

pub mod candidate_diff;
pub mod capability_manifest;
pub mod catalog;
pub mod clarified_parameters;
pub mod clearance_report;
pub mod command_catalog;
pub mod context_pack;
pub mod conversation;
pub mod conversation_journal;
pub mod curve_detail_page;
pub mod curve_inspection;
pub mod diagnostics;
pub mod document_settings;
pub mod evidence_contract;
pub mod export_action;
pub mod file_action;
mod group_casefold;
pub mod group_state;
pub mod groups;
pub mod host_service;
pub mod http_transport;
pub mod impact_report;
pub mod inspection_requests;
pub mod json;
pub mod loft_input_report;
pub mod mcp_launch_resolution;
pub mod mirror_array;
pub mod mcp_private_lifecycle;
pub mod modeling;
pub mod modeling_cancel;
pub mod modeling_constraints;
pub mod modeling_quality;
pub mod negative_space_design;
pub mod pinned_reads;
pub mod plan;
pub mod plan_review;
pub mod plan_schema;
pub mod primitives;
pub mod provider;
pub mod rail_pipe_design;
pub mod receipt_timeline;
pub mod recipe_lineage;
pub mod resume_capsule;
pub mod resume_reconciliation;
pub mod retry_guidance;
pub mod revolved_profile_design;
pub mod schema_sessions;
pub mod scoped_authority;
pub mod section_curve_family;
pub mod step_feedback;
pub mod surface_inspection;
pub mod surface_net_variation;
pub mod transcript_evidence;
pub mod transport;
pub mod ui_state;
pub mod verification;
pub mod visual;
pub mod windows_mcp_supervisor;
pub mod workflow_checkpoints;
pub mod workspace;

#[cfg(test)]
mod workflow_harness;
#[cfg(test)]
mod workflow_plan_tests;
#[cfg(test)]
mod workflow_responses_tests;
#[cfg(test)]
mod workflow_review_tests;
#[cfg(test)]
mod workflow_session_tests;

use conversation::{Conversation, Input};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

const MAX_INPUT: usize = 1_048_576;
const OUTPUT_CAPACITY: usize = 524_288;
struct Sessions {
    next: u64,
    items: HashMap<u64, Conversation>,
}
static SESSIONS: OnceLock<Mutex<Sessions>> = OnceLock::new();

fn map_workflow_scope_error(
    conversation: &mut Conversation,
    result: Result<Value, &'static str>,
) -> Result<Value, &'static str> {
    match result {
        Ok(v) => Ok(v),
        Err(code) => match conversation.take_modeling_scope_violation(code) {
            Some(v) => Ok(json!({"status":"failed","code":code,"violation":v.to_json()})),
            None => Err(code),
        },
    }
}

fn exchange(handle: u64, input: &str) -> Result<Value, &'static str> {
    let value = crate::json::strict_json(input).map_err(|_| "invalid_json")?;
    let trace_input = diagnostics::request_summary(&value);
    let operation = value["op"].as_str().unwrap_or("").to_owned();
    let request: Input = serde_json::from_value(value).map_err(|_| "invalid_request")?;
    if let Input::Activity {
        status,
        modeling,
        visual,
        elapsed_ms,
    } = request
    {
        return diagnostics::activity(&status, modeling, visual, elapsed_ms);
    }
    if let Input::ClassifyRetryGuidance { input } = request {
        let advice = retry_guidance::classify(&input)?;
        return Ok(json!({"status": "retry_guidance", "advice": advice}));
    }
    if let Input::CompileRevolvedProfileDesign { design, tolerance } = request {
        let batch = design.compile(tolerance)?;
        return Ok(json!({"status":"revolved_profile_compiled", "batch":batch,
            "derivation":design.derivation(),"applied":false}));
    }
    if let Input::CheckModelingStep {
        batch,
        step_id,
        fact,
        tolerance,
    } = request
    {
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err("invalid_tolerance");
        }
        batch.validate(tolerance)?;
        let step = batch
            .steps
            .iter()
            .find(|step| step.id == step_id)
            .ok_or("unknown_modeling_step")?;
        batch.check_cylinder_subtraction(step, &Value::Null, &fact, tolerance, None)?;
        return Ok(json!({"status":"modeling_step_checked"}));
    }
    if let Input::CheckModelingReceipt {
        batch,
        output,
        tolerance,
        require_planar,
        constraints,
    } = request
    {
        if !tolerance.is_finite() || tolerance <= 0. {
            return Err("invalid_tolerance");
        }
        if serde_json::to_vec(&output)
            .map_err(|_| "modeling_receipt_invalid")?
            .len()
            > modeling::MAX_RECEIPT_BYTES
        {
            return Err("modeling_receipt_budget");
        }
        batch.validate(tolerance)?;
        batch.check_output(&output, tolerance)?;
        if require_planar {
            modeling::check_planar_output(&output)?;
        }
        if let Some(ref envelope) = constraints {
            envelope.validate(&batch, tolerance)?;
            let report = envelope.evaluate(&batch, &output, tolerance)?;
            return Ok(json!({
                "status": "modeling_geometry_checked",
                "constraints": report,
            }));
        }
        return Ok(json!({"status":"modeling_geometry_checked"}));
    }
    if let Input::ValidateModelingError {
        batch,
        output,
        tolerance,
    } = request
    {
        return step_feedback::validate_error_receipt_for_batch(&batch, tolerance, output);
    }
    if let Input::ValidateModelingMcp { name, arguments } = request {
        modeling::validate_mcp(&name, &arguments)?;
        return Ok(json!({"status":"valid_modeling_mcp"}));
    }
    if let Input::PlanBevelEdges(plan_req) = request {
        return bevel_edges::plan_bevel_edges(&plan_req);
    }
    if let Input::CompileNegativeSpaceDesign { design, tolerance } = request {
        let tol = tolerance.unwrap_or(0.0);
        let batch = design.compile(tol)?;
        let targets = batch.targets();
        return Ok(json!({
            "status": "negative_space_compiled",
            "batch": batch,
            "targets": targets,
        }));
    }
    if let Input::VerifyNegativeSpaceReceipt {
        batch,
        source_volume,
        output,
        tolerance,
    } = request
    {
        return negative_space_design::verify_subtraction_receipt(
            &batch,
            source_volume,
            &output,
            tolerance,
        );
    }
    if let Input::UiStateRead { snapshot } = request {
        return Ok(json!({
            "status": "ui_state",
            "ui_state": ui_state::build_ui_state(&snapshot)?,
        }));
    }
    if let Input::ValidateShowPanel { arguments } = request {
        let map = arguments
            .as_object()
            .ok_or("invalid_show_panel_arguments")?;
        let normalized = ui_state::normalize_show_panel_args(map)?;
        return Ok(json!({
            "status": "show_panel_validated",
            "request": normalized,
        }));
    }
    if let Input::PlanShowPanel {
        request,
        open_panels,
        document_revision,
    } = request
    {
        return Ok(json!({
            "status": "show_panel_plan",
            "plan": ui_state::plan_show_panel(&request, &open_panels, document_revision)?,
        }));
    }
    if let Input::PlanSelection {
        mode,
        object_ids,
        expected_selection_ids,
        expected_selection_token,
        current_selection_ids,
        current_selection_truncated,
        current_selection_token,
        candidates,
        layers,
    } = request
    {
        return ai_selection::plan_selection(ai_selection::SelectionPlanInput {
            mode,
            object_ids,
            expected_selection_ids,
            expected_selection_token,
            current_selection_ids,
            current_selection_truncated,
            current_selection_token,
            candidates,
            layers,
        });
    }
    if let Input::PlanView {
        request,
        named_views,
        available_display_modes,
    } = request
    {
        return ai_view::plan_view(ai_view::ViewPlanInput {
            request,
            named_views,
            available_display_modes,
        });
    }
    if let Input::ValidateCreateGroup {
        groups,
        objects,
        layers,
        name,
        new_id,
    } = request
    {
        return Ok(
            json!({"status":"group_creation_plan","plan":group_state::creation(groups,objects,layers,name,new_id)?}),
        );
    }
    if let Input::ValidateUpdateGroup {
        groups,
        group_id,
        current_members,
        add_objects,
        remove_objects,
        layers,
    } = request
    {
        return Ok(json!({
            "status": "group_update_plan",
            "plan": group_state::plan_update(groups, group_id, current_members, add_objects, remove_objects, layers)?
        }));
    }
    if let Input::ValidateUngroup {
        groups,
        group_id,
        current_members,
        layers,
    } = request
    {
        return Ok(json!({
            "status": "ungroup_plan",
            "plan": group_state::plan_ungroup(groups, group_id, current_members, layers)?
        }));
    }
    if let Input::PlanDocumentSettings { action, current } = request {
        return Ok(
            json!({"status":"document_settings_plan","plan":document_settings::plan_settings(&action, &current)?}),
        );
    }
    if let Input::VerifyGroupMembers { expected, actual } = request {
        return Ok(
            json!({"status":"group_members","plan":group_state::verify_members(expected,actual)?}),
        );
    }
    if let Input::GroupRestorePlan {
        current,
        target,
        members,
    } = request
    {
        return Ok(
            json!({"status":"group_restore_plan","plan":group_state::plan(current,target,members)?}),
        );
    }
    if let Input::WorkspaceLayers { layers, targets } = request {
        return Ok(json!({"status":"layers","flags":workspace::layer_flags(layers,targets)?}));
    }
    if let Input::WorkspaceGroups {
        prefix,
        offset,
        limit,
        total_count,
        total_objects,
        groups,
        objects,
    } = request
    {
        return Ok(json!({
            "status": "groups",
            "page": (if prefix { groups::discover_groups_prefix } else { groups::discover_groups })(groups::GroupTableInput {
                offset,
                limit,
                total_count,
                total_objects,
                groups,
                objects,
            })?
        }));
    }
    if let Input::ValidateCreateLayer {
        layers,
        name,
        parent_id,
    } = request
    {
        return Ok(json!({
            "status": "create_layer_validated",
            "plan": workspace::validate_create_layer(layers, &name, parent_id.as_deref())?,
        }));
    }
    if let Input::ValidateWorkspaceSnapshot { snapshot } = request {
        let validated = workspace::validate_workspace_snapshot(&snapshot)?;
        return Ok(json!({
            "status": "workspace_snapshot_validated",
            "snapshot": validated,
        }));
    }
    if let Input::ValidateUpdateLayer {
        layers,
        current_layer_id,
        layer_id,
        name,
        color,
        visible,
        locked,
        make_current,
    } = request
    {
        return Ok(json!({
            "status": "update_layer_validated",
            "plan": workspace::validate_update_layer(workspace::UpdateLayerInput {
                layers,
                current_layer_id: current_layer_id.as_deref(),
                layer_id: &layer_id,
                name: name.as_deref(),
                color,
                visible,
                locked,
                make_current,
            })?,
        }));
    }
    if let Input::CheckPrimitiveGeometry { arguments, facts } = request {
        return arguments.check_geometry(facts);
    }
    if let Input::GeometrySummaryContract { claim } = request {
        return claim.validate();
    }
    if matches!(request, Input::IdentityContract {}) {
        return Ok(evidence_contract::capabilities());
    }
    if let Input::ValidatePlan { plan } = request {
        return plan.describe();
    }
    if matches!(request, Input::Catalog) {
        return Ok(
            json!({"status":"catalog","tools":catalog::definitions(),"operations":actions::operations()}),
        );
    }
    if matches!(request, Input::CompactToolDiscovery {}) {
        let discovery = schema_sessions::compact_discovery();
        return Ok(json!({
            "status": "compact_tool_discovery",
            "catalog_digest": discovery.catalog_digest,
            "tool_count": discovery.tool_count,
            "tools": discovery.tools,
            "enables_tools": discovery.enables_tools,
        }));
    }
    if handle == 0
        && let Input::ToolSchema {
            ref name,
            ref expected_catalog_digest,
        } = request
    {
        let record = schema_sessions::tool_schema(name, expected_catalog_digest.as_deref())?;
        return Ok(json!({
            "status": "tool_schema",
            "catalog_digest": record.catalog_digest,
            "schema_digest": record.schema_digest,
            "tool": record.tool,
            "enables_tool": record.enables_tool,
        }));
    }
    if let Input::CapabilityManifest {
        scope,
        expected_version,
        hooks,
        local_review_required,
    } = request
    {
        let manifest_request = capability_manifest::ManifestRequest {
            scope,
            // Omitted hooks mean the caller did not observe the actual host:
            // unavailable (named blockers), never present. A host may supply
            // hooks only from its own current-session observation.
            hooks: hooks.unwrap_or_else(capability_manifest::HostHooks::metadata_only),
            local_review_required: local_review_required
                .unwrap_or(scope == capability_manifest::ReaderScope::Modeling),
            expected_version,
        };
        return Ok(json!({
            "status": "capability_manifest",
            "manifest": capability_manifest::manifest(&manifest_request)?,
        }));
    }
    if let Input::CurveComparisonSummary { forward, reverse } = request {
        return curve_inspection::summarize_distances(&forward, &reverse);
    }
    if let Input::SummarizeRecipeLineage(lineage_input) = request {
        return recipe_lineage::summarize(&lineage_input);
    }
    if let Input::SurfaceNetVariation { request } = request {
        return surface_net_variation::author_draft(&request);
    }
    if let Input::CompareCandidates { base, candidate } = request {
        return candidate_diff::compare(&base, &candidate);
    }
    if let Input::CurveDetailPage {
        object_id,
        degree,
        closed,
        control_points,
        knots,
        page_kind,
        start,
        limit,
        revision_token,
        document_fingerprint,
    } = request
    {
        return curve_detail_page::build_page(curve_detail_page::CurveDetailInput {
            object_id,
            degree,
            closed,
            control_points,
            knots,
            page_kind,
            start,
            limit,
            revision_token,
            document_fingerprint,
        });
    }
    if let Input::ClearanceReportAdmit {
        pairs,
        threshold,
        admissions,
    } = request
    {
        let req = clearance_report::Request { pairs, threshold };
        let object_ids = clearance_report::admit_objects(&req, &admissions)?;
        return Ok(json!({
            "status": "clearance_report_admitted",
            "object_ids": object_ids,
        }));
    }
    if let Input::ClearanceReport {
        pairs,
        threshold,
        units,
        admissions,
        measurements,
        before_context,
        after_context,
        cancelled,
    } = request
    {
        return clearance_report::build_report(&clearance_report::ReportInput {
            pairs,
            threshold,
            units,
            admissions,
            measurements,
            before_context,
            after_context,
            cancelled,
        });
    }
    if let Input::SurfaceSamplePlan {
        arguments,
        domain_u,
        domain_v,
    } = request
    {
        return surface_inspection::plan_raw_uvs(&arguments, domain_u, domain_v);
    }
    if let Input::SurfaceSamplesAssemble {
        object_id,
        domain_u,
        domain_v,
        normalized_uvs,
        raw_samples,
        units,
    } = request
    {
        return surface_inspection::assemble_samples(
            &object_id,
            domain_u,
            domain_v,
            &normalized_uvs,
            &raw_samples,
            &units,
        );
    }
    if let Input::CompileSectionCurveFamily {
        arguments,
        approved_replacements,
    } = request
    {
        return section_curve_family::compile_draft_args_with_approved(
            &arguments,
            &approved_replacements,
        );
    }
    if let Input::LoftInputReport {
        sections,
        sample_count,
        before,
        after,
        observations,
    } = request
    {
        let count = sample_count.unwrap_or(loft_input_report::DEFAULT_SAMPLE_COUNT);
        let pinned =
            loft_input_report::build_report(&sections, count, &before, &after, &observations)?;
        let pin = pinned.pin().clone();
        let mut output = pinned.report;
        if handle != 0 {
            let mut sessions = SESSIONS
                .get_or_init(|| {
                    Mutex::new(Sessions {
                        next: 1,
                        items: HashMap::new(),
                    })
                })
                .lock()
                .map_err(|_| "backend_unavailable")?;
            let conversation = sessions.items.get_mut(&handle).ok_or("unknown_session")?;
            let report_id = conversation.record_loft_input_report_pin(pin);
            if let Some(obj) = output.as_object_mut() {
                obj.insert("report_id".into(), json!(report_id));
            }
        }
        return Ok(output);
    }
    if let Input::ValidateContextPackSelection { arguments } = request {
        // Sole owner of selection policy: strict ContextPackSelection
        // deserialization (unknown/forged fact fields rejected) plus
        // validate() (UUIDs, duplicates, limits, minimum budget). Returns
        // the normalized selection so Python need not mirror any rule.
        let selection: context_pack::ContextPackSelection =
            serde_json::from_value(arguments).map_err(|_| "invalid_context_pack_arguments")?;
        selection.validate().map_err(|code| match code {
            context_pack::PackError::BudgetTooSmall => "context_pack_budget_too_small",
            _ => "invalid_context_pack_arguments",
        })?;
        return Ok(json!({"status":"context_pack_selection_validated","selection":selection}));
    }
    if let Input::BuildContextPack { request } = request {
        // Host-only op: both Python consumers (MCP ModelingReader and the
        // in-app WorkflowSession.read_tool_result) call this with reads they
        // gathered from trusted SDK readers plus a local document
        // fingerprint bracket. Provider tool arguments never reach here.
        let pack = context_pack::build(&request).map_err(|code| match code {
            context_pack::PackError::InvalidArguments => "invalid_context_pack_arguments",
            context_pack::PackError::BudgetTooSmall => "context_pack_budget_too_small",
            context_pack::PackError::StaleDocument => "context_pack_stale_document",
            context_pack::PackError::MixedRevisions => "context_pack_mixed_revisions",
        })?;
        return Ok(json!({"status":"context_pack_built","pack":pack}));
    }
    if let Input::CompileRailPipeDesign { request } = request {
        let packet = rail_pipe_design::compile(&request)?;
        return Ok(json!({"status":"rail_pipe_design_compiled","packet":packet}));
    }
    if let Input::PlanAllowlistedCommand { command, tolerance } = request {
        let modeling::Action::Command {
            name,
            options,
            points,
            objects,
        } = command
        else {
            return Err("command_not_allowlisted");
        };
        let plan = allowlisted_commands::plan_command_action(
            &name, &options, &points, &objects, tolerance,
        )?;
        return Ok(json!({"status":"allowlisted_command_planned","plan":plan}));
    }
    if let Input::JournalList { root } = request {
        return conversation_journal::execute_request(
            conversation_journal::JournalRpcRequest::List { root },
        );
    }
    if let Input::JournalOpen { root, notebook_id } = request {
        return conversation_journal::execute_request(
            conversation_journal::JournalRpcRequest::Open { root, notebook_id },
        );
    }
    if let Input::JournalAppend {
        root,
        notebook_id,
        event,
    } = request
    {
        return conversation_journal::execute_request(
            conversation_journal::JournalRpcRequest::Append {
                root,
                notebook_id,
                event,
            },
        );
    }
    if let Input::JournalCheckpoint { root, notebook_id } = request {
        return conversation_journal::execute_request(
            conversation_journal::JournalRpcRequest::Checkpoint { root, notebook_id },
        );
    }
    if let Input::JournalDelete { root, notebook_id } = request {
        return conversation_journal::execute_request(
            conversation_journal::JournalRpcRequest::Delete { root, notebook_id },
        );
    }
    if let Input::WorkflowValidate { spec, tolerance } = request {
        let parsed = workflow_checkpoints::WorkflowSpec::parse_json(&spec)?;
        parsed.validate(tolerance.unwrap_or(0.0))?;
        return Ok(json!({
            "status": "workflow_validated",
            "workflow_id": parsed.workflow_id,
            "node_count": parsed.nodes.len(),
        }));
    }
    if matches!(request, Input::HttpState) {
        return Ok(http_transport::public_state());
    }
    if let Input::HttpCancel {
        conversation,
        token,
    } = request
    {
        let conv = conversation.or_else(|| (handle != 0).then_some(handle));
        if conv.is_none() && token.is_none() {
            return Err("invalid_request");
        }
        let report = http_transport::cancel_target(conv, token.as_ref());
        return Ok(json!({
            "status": "cancelled",
            "cancelled_slots": report.cancelled_slots,
            "physical_http_cancelled": report.physical_http_cancelled,
            "stages": report.stages,
        }));
    }
    if let Input::HttpSendTurn {
        token,
        binding,
        body,
        timeout_ms,
        api_key,
        require_active_session,
    } = request
    {
        let req = http_transport::HttpTurnRequest {
            conversation: handle,
            token: token.clone(),
            binding: binding.clone(),
            body,
            timeout_ms,
            api_key,
        };
        let outcome = match http_transport::prepare_turn(&req) {
            Err(outcome) => outcome,
            Ok(prepared) => {
                // Register the transport slot while SESSIONS is locked so a concurrent
                // cancel/close between preflight and socket creation cannot miss it.
                let slot_result = if require_active_session || (handle != 0 && token.is_some()) {
                    let Some(tok) = token.as_ref() else {
                        return Ok(json!({
                            "status": "cancelled",
                            "code": "cancelled",
                            "token": token,
                            "raw": Value::Null,
                            "failure": "cancelled",
                            "http_status": Value::Null,
                            "physical_http_cancelled": false,
                            "stage": "preflight",
                        }));
                    };
                    let sessions = SESSIONS
                        .get_or_init(|| {
                            Mutex::new(Sessions {
                                next: 1,
                                items: HashMap::new(),
                            })
                        })
                        .lock()
                        .map_err(|_| "backend_unavailable")?;
                    match sessions.items.get(&handle) {
                        Some(conv) => match conv.pending_transport_budget(tok, &binding) {
                            Ok(_) => http_transport::TransportSlot::acquire(handle, token.clone())
                                .ok_or("transport_busy"),
                            Err(code) => Err(code),
                        },
                        None => Err("cancelled"),
                    }
                } else {
                    http_transport::TransportSlot::acquire(handle, token.clone())
                        .ok_or("transport_busy")
                };
                match slot_result {
                    Ok(slot) => http_transport::send_prepared_with_slot(prepared, slot),
                    Err(code) => {
                        let status = match code {
                            "cancelled" => "cancelled",
                            "timeout" => "timeout",
                            _ => "transport_failed",
                        };
                        return Ok(json!({
                            "status": status,
                            "code": code,
                            "token": token,
                            "raw": Value::Null,
                            "failure": code,
                            "http_status": Value::Null,
                            "physical_http_cancelled": false,
                            "stage": "preflight",
                        }));
                    }
                }
            }
        };
        let value = outcome.to_json();
        let annotated = diagnostics::annotate(value.clone());
        if serde_json::to_vec(&annotated).map_or(true, |b| b.len() > OUTPUT_CAPACITY) {
            return Ok(json!({
                "status": "transport_failed",
                "code": "response_too_large",
                "token": token,
                "raw": Value::Null,
                "failure": "response_too_large",
                "http_status": Value::Null,
                "physical_http_cancelled": false,
                "stage": "cleanup",
            }));
        }
        return Ok(value);
    }
    if let Input::MirrorTransformPlan { origin, normal } = request {
        let plan = mirror_array::mirror_matrix(origin, normal)?;
        return Ok(json!({"status": "mirror_transform_plan", "plan": plan}));
    }
    if let Input::ArrayTransformPlan {
        kind,
        count,
        offset,
        axis_origin,
        axis_direction,
        angle_degrees,
        tolerance,
    } = request
    {
        let plan = mirror_array::array_transforms(
            kind,
            count,
            offset,
            axis_origin,
            axis_direction,
            angle_degrees,
            tolerance.unwrap_or(0.0),
        )?;
        return Ok(json!({"status": "array_transform_plan", "plan": plan}));
    }
    let mut sessions = SESSIONS
        .get_or_init(|| {
            Mutex::new(Sessions {
                next: 1,
                items: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| "backend_unavailable")?;
    if let Input::Create { binding } = request {
        if handle != 0 || sessions.items.len() >= 32 {
            return Err("session_limit");
        }
        let id = sessions.next;
        let conversation = Conversation::new(id, binding)?;
        sessions.next += 1;
        sessions.items.insert(id, conversation);
        return Ok(json!({"status":"created","handle":id}));
    }
    if matches!(request, Input::Close) {
        sessions.items.remove(&handle).ok_or("unknown_session")?;
        drop(sessions);
        let cancelled = http_transport::cancel_conversation(handle);
        return Ok(
            json!({"status":"closed","physical_http_cancelled":cancelled.physical_http_cancelled}),
        );
    }
    if let Input::JournalFlushSession { root, notebook_id } = request {
        let pending = {
            let conversation = sessions.items.get_mut(&handle).ok_or("unknown_session")?;
            conversation.drain_journal_events()
        };
        drop(sessions);
        let flush_res: Result<Value, (&'static str, Vec<conversation_journal::JournalEventInput>)> =
            match conversation_journal::validate_notebook_id(&notebook_id)
                .and_then(|()| conversation_journal::JournalStore::new(root))
            {
                Ok(store) => conversation_journal::flush_events(&store, &notebook_id, pending).map(
                    |notebook| {
                        json!({
                            "status": "journal_session_flushed",
                            "notebook": notebook,
                        })
                    },
                ),
                Err(code) => Err((code, pending)),
            };
        let mut sessions = SESSIONS
            .get_or_init(|| {
                Mutex::new(Sessions {
                    next: 1,
                    items: HashMap::new(),
                })
            })
            .lock()
            .map_err(|_| "backend_unavailable")?;
        let final_result = match flush_res {
            Ok(val) => Ok(val),
            Err((code, remaining)) => {
                if let Some(conversation) = sessions.items.get_mut(&handle) {
                    conversation.prepend_journal_events(remaining);
                }
                Err(code)
            }
        };
        if let Some(conversation) = sessions.items.get_mut(&handle) {
            conversation
                .trace
                .record(&operation, trace_input, &final_result);
        }
        return final_result;
    }
    let conversation = sessions.items.get_mut(&handle).ok_or("unknown_session")?;
    let result = match request {
        Input::Diagnostics => Ok(conversation.trace.snapshot()),
        Input::ReceiptTimeline {} => Ok(conversation.receipt_timeline()),
        Input::TranscriptEvidence {} => Ok(conversation.transcript_evidence()),
        Input::RecordTranscriptReceipt { binding, receipt } => {
            conversation.record_transcript_receipt(binding, receipt)
        }
        Input::RecordTranscriptRead { binding, read } => {
            conversation.record_transcript_read(binding, read)
        }
        Input::RecordTranscriptEdit { binding, edit } => {
            conversation.record_transcript_edit(binding, edit)
        }
        Input::RecordTranscriptUndo { binding, undo } => {
            conversation.record_transcript_undo(binding, undo)
        }
        Input::SyncTranscriptContext { binding, context } => {
            conversation.sync_transcript_context(binding, context)
        }
        Input::ExportTranscriptHistory {} => conversation.export_transcript_history(),
        Input::ReopenTranscriptHistory {
            binding,
            archive_json,
            current,
        } => conversation.reopen_transcript_history(binding, &archive_json, current),
        Input::ProviderLimitRecovery { enabled } => conversation.provider_limit_recovery(enabled),
        Input::CompatibleShortReasoning { enabled } => {
            conversation.compatible_short_reasoning(enabled)
        }
        Input::ExternalRevolvedProfileDesign {
            binding,
            request_id,
            design,
            context,
        } => conversation.external_revolved_profile_design(binding, request_id, design, context),
        Input::VerifyLoftInputReportFreshness { report_id, current } => {
            conversation.verify_loft_input_report_freshness(&report_id, &current)
        }
        Input::ExternalModeling {
            binding,
            request_id,
            batch,
            context,
            constraints,
        } => match conversation.external_modeling_with_constraints(
            binding,
            request_id,
            batch,
            context,
            constraints,
        ) {
            Ok(v) => Ok(v),
            Err(code) => match conversation.take_modeling_scope_violation(code) {
                Some(v) => Ok(json!({"status":"failed","code":code,"violation":v.to_json()})),
                None => Err(code),
            },
        },
        Input::ExternalNegativeSpaceDesign {
            binding,
            request_id,
            design,
            context,
        } => conversation.external_negative_space_design(binding, request_id, design, context),
        Input::ExternalModelingResult {
            binding,
            request_id,
        } => conversation.external_modeling_result(binding, request_id),
        Input::CancelExternalModeling {
            binding,
            request_id,
        } => conversation.cancel_external_modeling(binding, request_id),
        Input::ModelingMode { mode } => conversation.modeling_mode(mode),
        Input::SetModelingScope { binding, grant } => {
            conversation.set_modeling_scope(binding, grant)
        }
        Input::RevokeModelingScope { binding } => conversation.revoke_modeling_scope(binding),
        Input::ModelingScopeState => Ok(conversation.modeling_scope_state()),
        Input::TurnIntent { intent } => conversation.set_turn_intent(intent),
        Input::ModelingFrame { bounds, projection } => modeling::framing(bounds, projection),
        Input::ModelingView { direction } => modeling::view_basis(direction),
        Input::ExternalExport {
            binding,
            request_id,
            request,
            context,
        } => conversation.external_export(binding, request_id, request, context),
        Input::BeginExternalExport {
            binding,
            request_id,
            current,
        } => conversation.begin_external_export(binding, request_id, current),
        Input::FinishExternalExport {
            binding,
            request_id,
            current,
            outcome,
            file_bytes,
        } => conversation.finish_external_export(binding, request_id, current, outcome, file_bytes),
        Input::AbortExternalExport {
            binding,
            request_id,
        } => conversation.abort_external_export(binding, request_id),
        Input::ExternalExportResult {
            binding,
            request_id,
        } => conversation.external_export_result(binding, request_id),
        Input::ExternalFileAction {
            binding,
            request_id,
            kind,
            context,
            doc_state,
        } => conversation.external_file_action(binding, request_id, kind, context, doc_state),
        Input::CheckExternalFileActionContext {
            binding,
            request_id,
            current,
        } => conversation.check_external_file_action_context(binding, request_id, current),
        Input::SettleExternalFileActionUnsaved {
            binding,
            request_id,
            before,
            current,
            proceed,
            outcome_if_stopped,
        } => conversation.settle_external_file_action_unsaved(
            binding,
            request_id,
            before,
            current,
            proceed,
            outcome_if_stopped,
        ),
        Input::DecideExternalFileAction {
            binding,
            request_id,
            current,
            allow,
        } => conversation.decide_external_file_action(binding, request_id, current, allow),
        Input::FinishExternalFileAction {
            binding,
            request_id,
            current,
            outcome,
            file_bytes,
            object_count,
        } => conversation.finish_external_file_action(
            binding,
            request_id,
            current,
            outcome,
            file_bytes,
            object_count,
        ),
        Input::AbortExternalFileAction {
            binding,
            request_id,
        } => conversation.abort_external_file_action(binding, request_id),
        Input::ExternalFileActionResult {
            binding,
            request_id,
        } => conversation.external_file_action_result(binding, request_id),
        Input::ExternalVisual {
            binding,
            request_id,
            context,
        } => conversation.external_visual(binding, request_id, context),
        Input::DecideExternalVisual {
            binding,
            request_id,
            current,
            allow,
        } => conversation.decide_external_visual(binding, request_id, current, allow),
        Input::ConsumeExternalVisual {
            binding,
            request_id,
            current,
        } => conversation.consume_external_visual(binding, request_id, current),
        Input::FinishExternalVisual {
            binding,
            request_id,
            current,
            output,
        } => conversation.finish_external_visual(binding, request_id, current, output),
        Input::AbortExternalVisual {
            binding,
            request_id,
            code,
        } => conversation.abort_external_visual(binding, request_id, code),
        Input::ExternalVisualResult {
            binding,
            request_id,
        } => conversation.external_visual_result(binding, request_id),
        Input::ResolveRetryGuidance {
            binding,
            domain,
            request_id,
            status,
            code,
            is_error,
        } => {
            conversation.resolve_retry_guidance(binding, domain, request_id, status, code, is_error)
        }
        Input::ConsumeExport {
            token,
            binding,
            call_id,
        } => conversation.consume_export(token, binding, call_id),
        Input::FinishExport {
            token,
            binding,
            call_id,
            outcome,
            file_bytes,
        } => conversation.finish_export(token, binding, call_id, outcome, file_bytes),
        Input::StageFileAction {
            token,
            binding,
            call_id,
            context,
            doc_state,
        } => conversation.stage_file_action(token, binding, call_id, context, doc_state),
        Input::SettleFileActionUnsaved {
            token,
            binding,
            call_id,
            before,
            current,
            proceed,
            outcome_if_stopped,
        } => conversation.settle_file_action_unsaved_with_before(
            token,
            binding,
            call_id,
            before,
            current,
            proceed,
            outcome_if_stopped,
        ),
        Input::DecideFileAction {
            token,
            binding,
            call_id,
            current,
            allow,
        } => conversation.decide_file_action(token, binding, call_id, current, allow),
        Input::FinishFileAction {
            token,
            binding,
            call_id,
            current,
            outcome,
            file_bytes,
            object_count,
        } => conversation.finish_file_action(
            token,
            binding,
            call_id,
            current,
            outcome,
            file_bytes,
            object_count,
        ),
        Input::DecideVisual {
            token,
            binding,
            call_id,
            allow,
        } => conversation.decide_visual(token, binding, call_id, allow),
        Input::StageModeling {
            owner,
            binding,
            call_id,
            context,
            constraints,
        } => conversation.stage_modeling_with_constraints(
            owner,
            binding,
            call_id,
            context,
            constraints,
        ),
        Input::DecideModeling {
            ticket,
            binding,
            current,
            allow,
            constraints,
        } => match conversation.decide_modeling_with_constraints(
            ticket,
            binding,
            current,
            allow,
            constraints.as_ref(),
        ) {
            Ok(v) => Ok(v),
            Err(code) => match conversation.take_modeling_scope_violation(code) {
                Some(v) => Ok(json!({"status":"failed","code":code,"violation":v.to_json()})),
                None => Err(code),
            },
        },
        Input::ModelingImpactReport {
            ticket,
            binding,
            current,
            inspected_objects,
        } => conversation.modeling_impact_report(ticket, binding, current, inspected_objects),
        Input::ConsumeModeling {
            ticket,
            binding,
            current,
            constraints,
        } => match conversation.consume_modeling_with_constraints(
            ticket,
            binding,
            current,
            constraints.as_ref(),
        ) {
            Ok(v) => Ok(v),
            Err(code) => match conversation.take_modeling_scope_violation(code) {
                Some(v) => Ok(json!({"status":"failed","code":code,"violation":v.to_json()})),
                None => Err(code),
            },
        },
        Input::ModelingPublication {
            ticket,
            binding,
            output,
            is_error,
        } => conversation.modeling_publication(ticket, binding, output, is_error),
        Input::ModelingResult { ticket } => conversation.modeling_result(ticket),
        Input::ToolSchema {
            name,
            expected_catalog_digest,
        } => conversation.tool_schema(&name, expected_catalog_digest.as_deref()),
        Input::SetToolSubset {
            binding,
            tool_names,
            expected_catalog_digest,
        } => conversation.set_tool_subset(binding, tool_names, expected_catalog_digest),
        Input::Reset { binding } => conversation.rebind(binding),
        Input::Begin {
            binding,
            text,
            context,
            timeout_ms,
            max_tokens,
            tool_subset,
            catalog_digest,
            intent,
        } => conversation.begin_with_options(
            binding,
            text,
            context,
            timeout_ms,
            max_tokens,
            schema_sessions::TurnSchemaRequest {
                tool_subset,
                expected_catalog_digest: catalog_digest,
            },
            intent,
        ),
        Input::Complete {
            token,
            binding,
            raw,
            failure,
            physical_http_cancelled,
        } => Ok(conversation.complete_with_physical_cancel(
            token,
            binding,
            raw,
            failure,
            physical_http_cancelled,
        )),
        Input::Results {
            token,
            binding,
            results,
        } => conversation.results(token, binding, results),
        Input::ResolveCall {
            token,
            binding,
            call_id,
        } => conversation.resolve_call(&token, binding, &call_id),
        Input::VerifyGeometry {
            token,
            binding,
            call_id,
            measurement,
        } => conversation.verify_geometry(token, binding, call_id, measurement),
        Input::ProposeCircle {
            token,
            binding,
            call_id,
            expected,
        } => conversation.stage_circle(token, binding, call_id, expected),
        Input::ProposeBox {
            token,
            binding,
            call_id,
            context,
        } => conversation.stage_box(token, binding, call_id, context),
        Input::DecideBox {
            binding,
            proposal,
            current,
            accepted,
        } => conversation.decide_box(binding, proposal, current, accepted),
        Input::ReviewProposal {
            binding,
            proposal,
            current,
            accepted,
        } => conversation.review_proposal(binding, *proposal, current, accepted),
        Input::CheckProposal {
            binding,
            id,
            current,
        } => conversation.check_proposal(binding, id, current),
        Input::StagePrimitivePrototype {
            owner,
            binding,
            arguments,
            context,
        } => conversation.stage_primitive(owner, binding, arguments, context),
        Input::DecidePrimitivePrototype {
            binding,
            proposal,
            current,
            accepted,
        } => conversation.decide_primitive(binding, proposal, current, accepted),
        Input::TakePrimitivePrototype {
            binding,
            proposal,
            current,
        } => conversation.take_primitive(binding, proposal, current),
        Input::StageAcceptedReview {
            owner,
            binding,
            call_id,
            context,
        } => conversation.stage_accepted_review(owner, binding, call_id, context),
        Input::AcceptedReviewState {
            owner,
            binding,
            call_id,
        } => conversation.accepted_review_state(owner, binding, call_id),
        Input::DecideAcceptedReview {
            token,
            binding,
            action,
            current,
            allow,
        } => conversation.decide_accepted_review(token, binding, action, current, allow),
        Input::ConsumeAcceptedReview {
            token,
            binding,
            current,
        } => conversation.consume_accepted_review(token, binding, current),
        Input::RecordReviewPublication {
            token,
            binding,
            outcome,
        } => conversation.record_review_publication(token, binding, *outcome),
        Input::AcceptedReviewResult {
            owner,
            binding,
            call_id,
        } => conversation.accepted_review_result(owner, binding, call_id),
        Input::StagePlanDraft { binding, plan } => conversation.stage_plan_draft(binding, plan),
        Input::ReviewPlanDraft {
            ticket,
            binding,
            accepted,
        } => conversation.review_plan_draft(ticket, binding, accepted),
        Input::RevisePlanDraft {
            ticket,
            binding,
            plan,
        } => conversation.revise_plan_draft(ticket, binding, plan),
        Input::ExportResumeCapsule {
            document_fingerprint,
            units,
            undo_top_serial,
            unresolved_notes,
        } => conversation
            .export_resume_capsule(
                document_fingerprint,
                units,
                undo_top_serial,
                unresolved_notes,
            )
            .and_then(|capsule| {
                let capsule_json = capsule.to_json()?;
                Ok(json!({
                    "status": "resume_capsule",
                    "capsule": capsule,
                    "capsule_json": capsule_json,
                    "authority_carried": false,
                    "requires_current_reads": true,
                    "requires_fresh_authority": true
                }))
            }),
        Input::ResumeFromCapsule {
            binding,
            capsule_json,
            current,
        } => resume_capsule::ResumeCapsule::parse_json(&capsule_json)
            .and_then(|capsule| conversation.resume_from_capsule(binding, capsule, current)),
        Input::OpenPinnedRead {
            binding,
            object_ids,
            read_kinds,
            page_limit,
            context,
        } => conversation.open_pinned_read(binding, object_ids, read_kinds, page_limit, context),
        Input::BeginPinnedReadPage {
            binding,
            pin_id,
            cursor,
            context,
        } => conversation.begin_pinned_read_page(binding, pin_id, cursor, context),
        Input::CommitPinnedReadChunk {
            binding,
            pin_id,
            rows,
            context,
        } => conversation.commit_pinned_read_chunk(binding, pin_id, rows, context),
        Input::ClosePinnedRead { binding, pin_id } => {
            conversation.close_pinned_read(binding, pin_id)
        }
        Input::ReconcileResumeCapsule {
            binding,
            capsule_json,
            current,
            observations,
            prior_baselines,
            read_budget,
        } => resume_capsule::ResumeCapsule::parse_json(&capsule_json).and_then(|capsule| {
            conversation.reconcile_resume_capsule(
                binding,
                capsule,
                current,
                observations,
                prior_baselines,
                read_budget,
            )
        }),
        Input::CandidateDraft {
            binding,
            request_id,
            request,
        } => conversation.candidate_draft(binding, request_id, request),
        Input::ClarifiedParameterTemplate {
            token,
            binding,
            call_id,
            document_units,
        } => conversation.clarified_parameter_template(token, binding, call_id, document_units),
        Input::ClarifiedParameterAnswers {
            token,
            binding,
            call_id,
            document_units,
        } => conversation.clarified_parameter_answers(token, binding, call_id, document_units),
        Input::ExternalParameterTemplate {
            binding,
            request_id,
            template,
            document_units,
        } => {
            conversation.external_parameter_template(binding, request_id, template, document_units)
        }
        Input::ExternalParameterAnswers {
            binding,
            request_id,
            answers,
            document_units,
        } => conversation.external_parameter_answers(binding, request_id, answers, document_units),
        Input::JournalSessionEvents => Ok(json!({
            "status": "journal_session_events",
            "events": conversation.journal_events(),
            "display_only": true,
            "mode": modeling::Mode::Review,
            "pending_count": 0,
        })),
        Input::WorkflowCreate {
            binding,
            spec,
            context,
        } => workflow_checkpoints::WorkflowSpec::parse_json(&spec)
            .and_then(|parsed| conversation.workflow_create(binding, parsed, context)),
        Input::WorkflowStatus {
            binding,
            workflow_id,
        } => conversation.workflow_status(binding, &workflow_id),
        Input::WorkflowRefreshCheckpoint {
            binding,
            workflow_id,
            current,
        } => conversation.workflow_refresh_checkpoint(binding, &workflow_id, current),
        Input::WorkflowStageNode {
            binding,
            workflow_id,
            node_id,
            request_id,
            current,
        } => {
            let res = conversation.workflow_stage_node(
                binding,
                &workflow_id,
                &node_id,
                request_id,
                current,
            );
            map_workflow_scope_error(conversation, res)
        }
        Input::WorkflowDecideNode {
            binding,
            workflow_id,
            node_id,
            ticket,
            current,
            allow,
        } => {
            let res = conversation.workflow_decide_node(
                binding,
                &workflow_id,
                &node_id,
                ticket,
                current,
                allow,
            );
            map_workflow_scope_error(conversation, res)
        }
        Input::WorkflowConsumeNode {
            binding,
            workflow_id,
            node_id,
            ticket,
            current,
        } => {
            let res = conversation.workflow_consume_node(
                binding,
                &workflow_id,
                &node_id,
                ticket,
                current,
            );
            map_workflow_scope_error(conversation, res)
        }
        Input::WorkflowRecordPublication {
            binding,
            workflow_id,
            node_id,
            request_id,
            output,
            is_error,
            post_context,
        } => conversation.workflow_record_publication(
            binding,
            &workflow_id,
            &node_id,
            &request_id,
            output,
            is_error,
            post_context,
        ),
        Input::WorkflowPollNode {
            binding,
            workflow_id,
            node_id,
        } => conversation.workflow_poll_node(binding, &workflow_id, &node_id),
        Input::WorkflowCancel {
            binding,
            workflow_id,
        } => conversation.workflow_cancel(binding, &workflow_id),
        Input::State => Ok(conversation.public_state()),
        Input::Poll => Ok(conversation.poll_timeout()),
        Input::Cancel => Ok(conversation.cancel()),
        _ => Err("invalid_request"),
    };
    conversation.trace.record(&operation, trace_input, &result);
    result
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_workflow_abi() -> u32 {
    1
}

/// JSON contract revision, independent of the unchanged buffer ABI. Revision 12
/// adds clarified parameter draft templates and typed answer resolution
/// (`clarified_parameter_template`, `clarified_parameter_answers`, and MCP
/// `external_parameter_*` routes) on top of revision 11.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_workflow_api_revision() -> u32 {
    12
}

#[cfg(test)]
#[test]
fn workflow_modeling_contract_revision() {
    assert_eq!(narwhal_workflow_abi(), 1);
    assert_eq!(narwhal_workflow_api_revision(), 12);
}

/// Caller owns valid nonoverlapping buffers. The full fixed output capacity is
/// required BEFORE running an operation, so a too-small buffer cannot consume a
/// request and induce an ambiguous retry. No allocation/pointer crosses the ABI.
///
/// # Safety
///
/// `input` must be valid for reads of `length` bytes and `output` valid for
/// writes of `capacity` bytes, and the two ranges must not overlap. Null
/// pointers, `length > MAX_INPUT` and `capacity < OUTPUT_CAPACITY` are refused
/// with -1 before either buffer is touched.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_workflow_json(
    handle: u64,
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if input.is_null() || output.is_null() || length > MAX_INPUT || capacity < OUTPUT_CAPACITY {
        return -1;
    }
    let result = std::panic::catch_unwind(|| {
        let bytes = unsafe { std::slice::from_raw_parts(input, length) };
        let result = std::str::from_utf8(bytes)
            .map_err(|_| "invalid_utf8")
            .and_then(|s| exchange(handle, s));
        let value = diagnostics::annotate(
            result.unwrap_or_else(|code| json!({"status":"failed","code":code})),
        );
        let bytes = serde_json::to_vec(&value).map_err(|_| ())?;
        if bytes.len() > OUTPUT_CAPACITY {
            return Err(());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
        }
        Ok(bytes.len() as isize)
    });
    result.ok().and_then(Result::ok).unwrap_or(-1)
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_conversation_journal_abi() -> u32 {
    1
}

/// Caller owns valid nonoverlapping buffers (`capacity >= OUTPUT_CAPACITY`,
/// `length <= MAX_INPUT`). Exposes crash-safe local conversation notebook
/// operations (`list`, `open`, `append`, `checkpoint`, `delete`) with zero
/// carried execution authority.
///
/// # Safety
///
/// `input` must be valid for reads of `length` bytes and `output` valid for
/// writes of `capacity` bytes, and the two ranges must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_conversation_journal_json(
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if input.is_null() || output.is_null() || length > MAX_INPUT || capacity < OUTPUT_CAPACITY {
        return -1;
    }
    let result = std::panic::catch_unwind(|| {
        let bytes = unsafe { std::slice::from_raw_parts(input, length) };
        let result = std::str::from_utf8(bytes)
            .map_err(|_| "invalid_utf8")
            .and_then(conversation_journal::execute_rpc);
        let value = diagnostics::annotate(
            result.unwrap_or_else(|code| json!({"status":"failed","code":code})),
        );
        let bytes = serde_json::to_vec(&value).map_err(|_| ())?;
        if bytes.len() > OUTPUT_CAPACITY {
            return Err(());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
        }
        Ok(bytes.len() as isize)
    });
    result.ok().and_then(Result::ok).unwrap_or(-1)
}

#[cfg(test)]
mod v4_tests {
    use super::*;
    struct Boundary {
        handle: u64,
        scratch: Vec<u8>,
        calls: usize,
        input_bytes: usize,
        output_bytes: usize,
    }
    impl Boundary {
        fn new() -> Self {
            Self {
                handle: 0,
                scratch: vec![0; OUTPUT_CAPACITY],
                calls: 0,
                input_bytes: 0,
                output_bytes: 0,
            }
        }
        fn rpc(&mut self, value: Value) -> Value {
            let raw = serde_json::to_vec(&value).unwrap();
            // Test-owned nonoverlapping buffers satisfy the unchanged FFI contract.
            let size = unsafe {
                narwhal_workflow_json(
                    self.handle,
                    raw.as_ptr(),
                    raw.len(),
                    self.scratch.as_mut_ptr(),
                    self.scratch.len(),
                )
            };
            assert!(size > 0 && size as usize <= self.scratch.len());
            self.calls += 1;
            self.input_bytes += raw.len();
            self.output_bytes += size as usize;
            let result: Value = serde_json::from_slice(&self.scratch[..size as usize]).unwrap();
            assert_ne!(result["status"], "failed", "{result}");
            if result["status"] == "created" {
                self.handle = result["handle"].as_u64().unwrap();
            }
            result
        }
    }
    /// OURS: process-local fixture for Main's real publisher tests, never a library export.
    #[test]
    fn v4_main_publisher_bridge() {
        use std::io::{BufRead, Read, Write};

        const TEST: &str = "v4_tests::v4_main_publisher_bridge";
        let args: Vec<String> = std::env::args().skip(1).collect();
        // Do not even inspect stdin in a normal test run (it may be an open terminal).
        if std::env::var("NARWHAL_TEST_V4_PUBLISHER_BRIDGE").as_deref() != Ok("1")
            || !args.iter().any(|arg| arg == "--exact")
            || !args.iter().any(|arg| arg == TEST)
            || !args.iter().any(|arg| arg == "--nocapture")
        {
            return;
        }
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            // Echoed on the reply: the host may wait on several calls at once.
            id: u64,
            handle: u64,
            // Bytes preserve duplicate keys, invalid UTF-8 and all original ABI input.
            data: Vec<u8>,
        }
        const MAX_FRAME: usize = MAX_INPUT * 4 + 128;
        let stdin = std::io::stdin();
        let mut reader = stdin.lock();
        // The real C ABI is reentrant: since #267 a blocking `http_send_turn` runs on a
        // worker thread while the UI thread cancels/closes the same session. Serve each
        // such call on its own thread so the fixture keeps that concurrency contract.
        let writer = std::sync::Arc::new(std::sync::Mutex::new(std::io::stdout()));
        let reply =
            |writer: &std::sync::Mutex<std::io::Stdout>, id: u64, size: isize, data: &str| {
                let mut out = writer.lock().unwrap();
                // Leading newline separates this from libtest's `test ...` progress text.
                writeln!(
                    out,
                    "\nNARWHAL_V4_PUBLISHER_JSON:{}",
                    json!({"id":id,"size":size,"data":data})
                )
                .unwrap();
                out.flush().unwrap();
            };
        let mut workers = Vec::new();
        // The launcher additionally bounds total lifetime and each exchange, including
        // partial lines. A message/count limit alone cannot bound a blocked pipe read.
        for _ in 0..4096 {
            let mut line = Vec::new();
            let count = reader
                .by_ref()
                .take((MAX_FRAME + 1) as u64)
                .read_until(b'\n', &mut line)
                .unwrap();
            if count == 0 {
                break;
            }
            assert!(
                count <= MAX_FRAME && line.last() == Some(&b'\n'),
                "bridge_frame_limit"
            );
            let request: Request = serde_json::from_slice(&line).expect("bridge_request");
            // Explicit test-process control, not a normal ABI/JSON operation. It
            // drives real expiry logic without a five-minute GUI test sleep.
            let control = std::str::from_utf8(&request.data)
                .ok()
                .and_then(|text| crate::json::strict_json(text).ok());
            if let Some(control) = control.filter(|v| v["op"] == "fixture_advance_review_ms") {
                let result = (|| {
                    if control.as_object().is_none_or(|map| map.len() != 2) {
                        return Err("fixture_clock_request");
                    }
                    let delta = control["delta_ms"]
                        .as_u64()
                        .ok_or("fixture_clock_request")?;
                    let mut sessions = SESSIONS
                        .get()
                        .ok_or("unknown_session")?
                        .lock()
                        .map_err(|_| "session_lock")?;
                    sessions
                        .items
                        .get_mut(&request.handle)
                        .ok_or("unknown_session")?
                        .advance_review_fixture_clock(delta)
                })();
                let data = match result {
                    Ok(()) => json!({"status":"fixture_clock_advanced"}),
                    Err(code) => json!({"status":"failed","code":code}),
                }
                .to_string();
                reply(&writer, request.id, data.len() as isize, &data);
                continue;
            }
            let blocking = serde_json::from_slice::<Value>(&request.data)
                .ok()
                .is_some_and(|v| v["op"] == "http_send_turn");
            if blocking {
                let writer = writer.clone();
                workers.push(std::thread::spawn(move || {
                    let mut output = vec![0u8; OUTPUT_CAPACITY];
                    let size = unsafe {
                        narwhal_workflow_json(
                            request.handle,
                            request.data.as_ptr(),
                            request.data.len(),
                            output.as_mut_ptr(),
                            output.len(),
                        )
                    };
                    let data = if size > 0 {
                        std::str::from_utf8(&output[..size as usize]).unwrap()
                    } else {
                        ""
                    };
                    reply(&writer, request.id, size, data);
                }));
                continue;
            }
            let mut output = vec![0u8; OUTPUT_CAPACITY];
            let size = unsafe {
                narwhal_workflow_json(
                    request.handle,
                    request.data.as_ptr(),
                    request.data.len(),
                    output.as_mut_ptr(),
                    output.len(),
                )
            };
            let data = if size > 0 {
                let data = std::str::from_utf8(&output[..size as usize]).unwrap();
                let value: Value = serde_json::from_str(data).unwrap();
                if value["status"] == "created" {
                    // Creation, parsing and binding validation above are the ordinary flow.
                    // Test-only catalog admission; no accepted calls or receipts are injected.
                    let handle = value["handle"].as_u64().unwrap();
                    SESSIONS
                        .get()
                        .unwrap()
                        .lock()
                        .unwrap()
                        .items
                        .get_mut(&handle)
                        .unwrap()
                        .enable_primitive_fixture_catalog();
                }
                data
            } else {
                ""
            };
            reply(&writer, request.id, size, data);
        }
        for worker in workers {
            worker.join().unwrap();
        }
    }

    fn tool_reply(name: &str, id: &str, args: Value) -> String {
        json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":id,"type":"function",
            "function":{"name":name,"arguments":args.to_string()}}]}}]}).to_string()
    }
    #[test]
    fn v4_a30_full_ffi_lifecycle_profile() {
        let mut times = vec![];
        let mut totals = (0, 0, 0);
        for _ in 0..20 {
            let start = std::time::Instant::now();
            let mut io = Boundary::new();
            let binding = json!({"config":{"provider_id":"openai_compatible","model":"fixture","endpoint":"http://localhost/v1","credential_env":"TEST_KEY",
                "allow_insecure_remote":false,"include_selection":true},"document_context":"00000000000000000000000000000001","allow_reads":true});
            io.rpc(json!({"op":"create","binding":binding}));
            SESSIONS
                .get()
                .unwrap()
                .lock()
                .unwrap()
                .items
                .get_mut(&io.handle)
                .unwrap()
                .enable_primitive_fixture_catalog();
            io.rpc(json!({"op":"validate_plan","plan":{"version":1,"goal":"Inspect","units":"Millimeters","intent":"advice","questions":[],"steps":[
                {"id":"read","depends_on":[],"inputs":[],"action":{"operation":"read","arguments":{"tool":"narwhal.workspace","arguments":{}}},"expected":{"kind":"metadata","count":1},"verify":[{"kind":"object_count","count":1}]}]}}));
            let ready=io.rpc(json!({"op":"begin","binding":binding,"text":"profile","context":null,"timeout_ms":30000,"max_tokens":4096}));
            io.rpc(json!({"op":"complete","binding":binding,"token":ready["token"],"raw":tool_reply("narwhal_create_sphere","p1",json!({"center":[0,0,0],"radius":4})),"failure":null}));
            let context = json!({"append":{"document_session":binding["document_context"],"layer_id":"00000000-0000-0000-0000-000000000001","units":"Millimeters",
                "tolerance":0.01,"layer_available":true,"command_idle":true,"undo_ready":true},"undo_top_serial":0,"undo_next_serial":1});
            let review=io.rpc(json!({"op":"stage_accepted_review","owner":ready["token"],"binding":binding,"call_id":"p1","context":context}))["review"].clone();
            io.rpc(json!({"op":"decide_accepted_review","token":review["token"],"binding":binding,"action":review["action"],"current":context,"allow":true}));
            io.rpc(json!({"op":"consume_accepted_review","token":review["token"],"binding":binding,"current":context}));
            let object_id = "00000000-0000-0000-0000-000000000007";
            io.rpc(json!({"op":"record_review_publication","token":review["token"],"binding":binding,"outcome":{"outcome":"succeeded","object_id":object_id,"units":"Millimeters","action":review["action"],
                "geometry":{"proxy_solid":true,"airtight":true,"face_types":{"SPHERE":1},"recipe_kind":"sphere","volume":4./3.*std::f64::consts::PI*64.,"bounds":[[-4,-4,-4],[4,4,4]]}}}));
            let result=io.rpc(json!({"op":"accepted_review_result","owner":ready["token"],"binding":binding,"call_id":"p1"}))["result"].clone();
            io.rpc(
                json!({"op":"results","token":ready["token"],"binding":binding,"results":[result]}),
            );
            let read=io.rpc(json!({"op":"begin","binding":binding,"text":null,"context":null,"timeout_ms":30000,"max_tokens":4096}));
            io.rpc(json!({"op":"complete","binding":binding,"token":read["token"],"raw":tool_reply("narwhal_object_summary","read1",json!({"object_id":object_id})),"failure":null}));
            io.rpc(json!({"op":"results","token":read["token"],"binding":binding,"results":[{"call_id":"read1","output":{"object_id":object_id},"is_error":false}]}));
            let verify=io.rpc(json!({"op":"begin","binding":binding,"text":null,"context":null,"timeout_ms":30000,"max_tokens":4096}));
            io.rpc(json!({"op":"complete","binding":binding,"token":verify["token"],"raw":tool_reply("narwhal_verify","verify1",json!({"call_id":"p1","object_id":object_id})),"failure":null}));
            let outcome=io.rpc(json!({"op":"resolve_call","token":verify["token"],"binding":binding,"call_id":"verify1"}));
            assert_eq!(outcome["output"]["creation_receipt_verified"], true);
            assert_eq!(outcome["output"]["post_action_object_observed"], true);
            assert_eq!(outcome["output"]["current_geometry_verified"], false);
            io.rpc(json!({"op":"close"}));
            assert!(
                !SESSIONS
                    .get()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .items
                    .contains_key(&io.handle)
            );
            totals = (io.calls, io.input_bytes, io.output_bytes);
            // The legacy primitive fixture keeps its bounded schema set; new
            // parameter tools are qualified independently on the production catalog.
            assert!(
                io.calls <= 20 && io.output_bytes < 105_000,
                "calls={} input={} output={}",
                io.calls,
                io.input_bytes,
                io.output_bytes
            );
            times.push(start.elapsed().as_micros());
        }
        times.sort_unstable();
        let memory = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let high_water = memory
            .lines()
            .find(|line| line.starts_with("VmHWM:"))
            .unwrap_or("VmHWM unavailable");
        println!(
            "V4_FFI_PROFILE rounds=20 median_us={} calls={} input_bytes={} output_bytes={} scratch_bytes={} {}; synthetic publisher facts, no geometry/network",
            times[10], totals.0, totals.1, totals.2, OUTPUT_CAPACITY, high_water
        );
    }
    #[test]
    fn v4_a27_close_removes_a_real_accepted_review_session() {
        let binding = json!({"config":{"provider_id":"openai_compatible","model":"fixture","endpoint":"http://localhost/v1","credential_env":"TEST_KEY",
            "allow_insecure_remote":false,"include_selection":true},"document_context":"00000000000000000000000000000001","allow_reads":true});
        let created = exchange(0, &json!({"op":"create","binding":binding}).to_string()).unwrap();
        let handle = created["handle"].as_u64().unwrap();
        SESSIONS
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .items
            .get_mut(&handle)
            .unwrap()
            .enable_primitive_fixture_catalog();
        let ready=exchange(handle,&json!({"op":"begin","binding":binding,"text":"fixture","context":null,"timeout_ms":30000,"max_tokens":4096}).to_string()).unwrap();
        let raw=json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[{"id":"p1","type":"function",
            "function":{"name":"narwhal_create_sphere","arguments":"{\"center\":[0,0,0],\"radius\":4}"}}]}}]}).to_string();
        assert_eq!(exchange(handle,&json!({"op":"complete","binding":binding,"token":ready["token"],"raw":raw,"failure":null}).to_string()).unwrap()["status"],"tool_calls");
        let context = json!({"append":{"document_session":binding["document_context"],"layer_id":"00000000-0000-0000-0000-000000000001","units":"Millimeters",
            "tolerance":0.01,"layer_available":true,"command_idle":true,"undo_ready":true},"undo_top_serial":0,"undo_next_serial":1});
        let review=exchange(handle,&json!({"op":"stage_accepted_review","owner":ready["token"],"binding":binding,"call_id":"p1","context":context}).to_string()).unwrap()["review"].clone();
        assert_eq!(
            exchange(handle, "{\"op\":\"close\"}").unwrap()["status"],
            "closed"
        );
        let late = json!({"op":"decide_accepted_review","token":review["token"],"binding":binding,"action":review["action"],"current":context,"allow":true});
        assert_eq!(
            exchange(handle, &late.to_string()).unwrap_err(),
            "unknown_session"
        );
    }
}
