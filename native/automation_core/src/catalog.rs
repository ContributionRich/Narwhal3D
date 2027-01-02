//! Shared CAD read/proposal semantics. Aliases never select arbitrary routes.
use crate::{
    actions,
    provider::{ToolCall, ToolDefinition},
};
use serde_json::{Map, Value, json};

pub const READS: [(&str, &str, &str); 20] = [
    (
        "narwhal.application_info",
        "narwhal_application_info",
        "Read application version and read-only permissions.",
    ),
    (
        "narwhal.document_summary",
        "narwhal_document_summary",
        "Read units, absolute/angle/relative tolerances and bounded document metadata. `revision` is an opaque token that changes with every committed change, undo and redo, and stays the same while nothing changes.",
    ),
    (
        "narwhal.selection_summary",
        "narwhal_selection_summary",
        "Read up to 64 selected whole-object IDs; selected faces, edges and vertices are in narwhal_components.",
    ),
    (
        "narwhal.object_summary",
        "narwhal_object_summary",
        "Read one object's attributes and declared representation, not geometric measurements.",
    ),
    (
        "narwhal.objects",
        "narwhal_objects",
        "Discover stable object UUIDs with bounded live offset pagination, not a consistent revision snapshot.",
    ),
    (
        "narwhal.layers",
        "narwhal_layers",
        "Read bounded layer pages with local and inherited document-layer flags where the initialized workspace can resolve them; not viewport visibility.",
    ),
    (
        "narwhal.groups",
        "narwhal_groups",
        "Discover stable group UUIDs and bounded member object UUIDs with live offset pagination, not a consistent revision snapshot; group names and table indices are mutable.",
    ),
    (
        "narwhal.workspace",
        "narwhal_workspace",
        "Read units, tolerance, current layer, active command/phase, active CPlane frame, and view name/projection when a viewport exists; missing UI or viewport stays explicitly unavailable.",
    ),
    (
        "narwhal.components",
        "narwhal_components",
        "Read up to 64 selected faces, edges and vertices as object UUID, kind and part index, with the source_revision that narwhal_sub_objects gives for that object; any change of the object's shape makes the index stale. Unavailable when the host reports no part selection; a part without an exact numbered shape is returned with a code and no index.",
    ),
    (
        "narwhal.context_pack",
        "narwhal_context_pack",
        "Build a bounded, deterministic context pack over explicitly requested object UUIDs and read kinds; arguments are a selection only (object_ids/read_kinds/budget_bytes), never facts. The host gathers current trusted reads for those IDs; mandatory identity first, optional detail evicted and marked explicitly.",
    ),
    (
        "narwhal.ui_state",
        "narwhal_ui_state",
        "Read bounded, redacted app UI state: open panels, active tab IDs, command-line prompt/options, and last 16 command history entries (no paths, URLs, or clipboard contents).",
    ),
    (
        "narwhal.object_attributes",
        "narwhal_object_attributes",
        "Read name, layer, colour, visibility and user text for 1 to 32 explicit object UUIDs. An unknown UUID is reported on its own row; user text over the size budget is marked truncated.",
    ),
    (
        "narwhal.sub_objects",
        "narwhal_sub_objects",
        "Read one object's exact faces (surface type and parameters), edges or vertices with stable part indices, 1 to 32 per page. Send an edge_index with the reply's source_revision as a bevel edge reference; any change of the object's shape makes both stale.",
    ),
    (
        "narwhal.history",
        "narwhal_history",
        "Read the Undo and Redo records with stable step IDs and the current position. A step ID is the step_id of the undo_to modeling action; it goes stale once its record leaves the history.",
    ),
    (
        "narwhal.blocks",
        "narwhal_blocks",
        "Read block definitions (name, member count, base point, nested definitions, instance counts) with bounded live offset pagination.",
    ),
    (
        "narwhal.block_instances",
        "narwhal_block_instances",
        "Read block instances with their row-major 4x4 transforms, nested ones included, with bounded live offset pagination.",
    ),
    (
        "narwhal.events_since",
        "narwhal_events_since",
        "Read what changed after a feed revision: objects added, changed or deleted, layers added, changed or deleted, selection changes, commands started or ended. Start with revision 0, then pass the revision of the last reply; more=true means that a next page is ready. status resync_required means that events were lost (or that the app restarted: pass back the session of the last reply to find out): read the document again and go on from the revision and session it gives.",
    ),
    (
        "narwhal.events_wait",
        "narwhal_events_wait",
        "Like narwhal_events_since, but with nothing new it waits up to timeout_ms (at most 4000) for the person or a command to change something, and returns no events when the time is over. The app stays usable meanwhile.",
    ),
    (
        "narwhal.commands",
        "narwhal_commands",
        "Read the portable command registry and available native typed options; unavailable metadata is null. Not execution support.",
    ),
    (
        "narwhal.operations",
        "narwhal_operations",
        "Discover typed operation schemas and real blockers; registry membership is not execution support.",
    ),
];
pub fn canonical(alias: &str) -> Option<&'static str> {
    READS
        .iter()
        .find(|(_, a, _)| *a == alias)
        .map(|(n, _, _)| *n)
}
pub fn definitions() -> Vec<ToolDefinition> {
    let mut tools: Vec<_> = READS
        .iter()
        .map(|(name, alias, description)| ToolDefinition {
            name: (*alias).into(),
            description: (*description).into(),
            parameters: schema(name),
        })
        .collect();
    tools.push(ToolDefinition {name:"narwhal_propose_circle".into(), description:"Construct a typed center/radius circle proposal for user review. Never executes it; missing authoritative document/Undo hooks keep production writes disabled. Center is world coordinates, orientation is the captured active CPlane.".into(), parameters:actions::circle_schema()});
    tools.push(ToolDefinition { name:"narwhal_create_box".into(),
        description:"Request creation of one new world-XYZ-aligned analytic box (a cube has equal size values) in document units. Origin is the minimum corner; size is positive X/Y/Z length. Narwhal displays exact dimensions for explicit human approval before creating anything. This appends a solid, never modifies selected objects. Use one box call per response; ask for dimensions if unclear.".into(),
        parameters:crate::box_action::schema() });
    tools.push(ToolDefinition { name:"narwhal_plan".into(),
        description:"Validate and preflight a CAD plan against current-turn read results and actual executor availability. Never executes or approves. Read workspace/needed objects first; keep arguments under 4096 bytes. Unknown operations/options are rejected; name missing capabilities using unsupported. Questions are unresolved, not assumed answered.".into(),
        parameters:crate::plan_schema::schema() });
    tools.push(ToolDefinition { name:"narwhal_verify".into(),
        description:"Verify current exact object geometry against explicit claims and document content revision, plus any separately approved Box/primitive receipt. Does not execute anything. Reports verified:true only when fresh authoritative exact measurements support every claimed dimension/topology check at the current revision; never infer success from provider prose or display proxies.".into(),
        parameters:crate::verification::schema() });
    tools.push(crate::modeling::definition());
    tools.push(ToolDefinition { name:"narwhal_inspect".into(), description:"Measure one current object by stable UUID: exact master bounds/volume/airtightness or curve closure/planarity/degree. Not a screenshot or design-quality judgment.".into(), parameters:schema("narwhal.object_summary") });
    tools.push(ToolDefinition{name:"narwhal_measure".into(),description:"Measure the minimum distance between two exact analytic solid/surface objects by UUID, in document units. Zero within tolerance means overlapping/touching, not a unified watertight solid. Meshes and objects without exact shapes are refused.".into(),parameters:measurement_schema()});
    tools.push(ToolDefinition{name:"narwhal_capture_view".into(),description:"Inspect appearance using one small JPEG of the active viewport, only after separate local image-sharing consent for this call. No desktop, other panes, paths or URLs. Use at most one capture per response; inspect and revise recognizability/features before declaring a design finished. A snapshot cannot prove exactness or manufacturability.".into(),parameters:schema("narwhal.capture_view")});
    tools.push(ToolDefinition{name:"narwhal_export".into(),description:"Export explicit existing object UUIDs to STEP or 3dm only after a local file-picker choice. The user must choose a NEW destination on every call, even in Build mode. Paths, overwrites, shell and URLs are not accepted. Canceling applies nothing. STEP requires existing qualified exact geometry; export does not verify design quality or solid validity. Never claim a save/export without its successful tool receipt.".into(),parameters:crate::export_action::schema()});
    tools.push(ToolDefinition{name:"narwhal_save".into(),description:"Save the active document to its current file path after explicit per-call local confirmation. Refused for an untitled document (use narwhal_save_as). No path, file, directory, or URL arguments are accepted; canceling applies nothing. Never claim a save succeeded without its canonical tool receipt.".into(),parameters:crate::file_action::schema()});
    tools.push(ToolDefinition{name:"narwhal_save_as".into(),description:"Save the active document to a destination chosen locally by the user via the file picker on every call. No path, file, directory, or URL arguments are accepted; canceling applies nothing. Never claim a save succeeded without its canonical tool receipt.".into(),parameters:crate::file_action::schema()});
    tools.push(ToolDefinition{name:"narwhal_open".into(),description:"Open a document chosen locally by the user via the file picker on every call. If the current document has unsaved changes, the application's normal unsaved-changes prompt runs first and never discards edits silently. No path, file, directory, or URL arguments are accepted; canceling the picker prevents document replacement but does not undo a save already approved at the unsaved-changes prompt.".into(),parameters:crate::file_action::schema()});
    tools.push(ToolDefinition{name:"narwhal_import".into(),description:"Import geometry from a file chosen locally by the user via the file picker on every call into the active document (one Undo record). No path, file, directory, or URL arguments are accepted; canceling applies nothing.".into(),parameters:crate::file_action::schema()});
    tools.push(ToolDefinition{name:"narwhal_frame".into(),description:"Select and frame explicit existing object UUIDs together in the active viewport. Changes selection/view only, not document geometry. Before visual inspection frame all design components, not just the most recently created eye or marker. Hidden/unavailable objects are refused.".into(),parameters:frame_schema()});
    tools.push(ToolDefinition{name:crate::ai_view::TOOL_NAME.into(),description:"Set the active viewport to a standard view, existing named view, projection (perspective or parallel), or display mode. Changes viewport state only; never mutates document geometry or Undo. Unknown named views or display modes are refused by name.".into(),parameters:crate::ai_view::schema()});
    tools.push(ToolDefinition{name:"narwhal_select".into(),description:"Set/add/remove whole-object selection by explicit UUIDs without moving camera, expanding groups, or mutating geometry. Requires ordered expected_selection_ids snapshot.".into(),parameters:crate::ai_selection::schema()});
    tools.push(ToolDefinition{name:"narwhal_show_panel".into(),description:"Bring an existing panel or tab forward by known panel_id and optional tab_id. View-only: no layout rearranging, no viewport splitting, zero Undo records, and no document revision change. Unknown panel or tab IDs are refused.".into(),parameters:crate::ui_state::show_panel_schema()});
    tools.push(ToolDefinition{name:"narwhal_curve_samples".into(),description:"Study an existing curve's actual shape through bounded normalized-parameter point/tangent/curvature samples, degree and control-point count. Works even when full NURBS inspection exceeds its point limit. Fractions refer to curve domain, not arc length. Start with 24 or32 samples; refine interesting fractional intervals. This does not rebuild or change the curve.".into(),parameters:crate::curve_inspection::samples_schema()});
    tools.push(ToolDefinition{name:"narwhal_compare_curves".into(),description:"Compare two existing curves by bidirectional sampled point-to-exact-curve distances and actual control-point counts. Use after synthesizing a simpler curve with curve/nurbs tools. The sampled maximum is approximate, NOT a certified global tolerance or Hausdorff bound; curves remain exact NURBS geometry. Original and candidate are not modified.".into(),parameters:crate::curve_inspection::compare_schema()});
    tools.push(ToolDefinition {
        name: "narwhal_receipt_timeline".into(),
        description: "Read last-32 native modeling/export receipt timeline (read-only).".into(),
        parameters: crate::receipt_timeline::schema(),
    });
    tools.push(ToolDefinition{name:"narwhal_pinned_read".into(),description:"Bounded consistent read pin (open/read/close) over <=64 UUIDs; explicit coverage, stale-pin refusal, read-only.".into(),parameters:crate::pinned_reads::schema()});
    tools.push(ToolDefinition{name:"narwhal_recipe_lineage".into(),description:"Read a bounded, redacted recipe lineage tree and exactness status by UUID. Provenance only, not replay proof.".into(),parameters:crate::recipe_lineage::schema()});
    tools.push(crate::surface_net_variation::definition());
    tools.push(ToolDefinition{name:"narwhal_reconcile_resume".into(),description:"Read-only reconciliation report for a stale resume capsule against current reads; never carries authority or proves unchanged geometry.".into(),parameters:crate::resume_reconciliation::tool_schema()});
    tools.push(ToolDefinition{name:"narwhal_draft".into(),description:"Edit, fork, inspect, list or discard session-owned modeling batch drafts (max 8, 48 KiB) with compare-and-swap revisions. Never approves or mutates document; submit Batch to narwhal_model.".into(),parameters:crate::candidate_workspace::schema()});
    tools.push(ToolDefinition{name:"narwhal_parameter_template".into(),description:"Author/update a draft template (<=16 typed slots bound to allowlisted Action fields, explicit document units, no defaults/approval).".into(),parameters:crate::clarified_parameters::template_schema()});
    tools.push(ToolDefinition{name:"narwhal_parameter_answers".into(),description:"Bind typed user answers to a draft template revision in explicit document units; emits Batch only when all slots resolve (no approval).".into(),parameters:crate::clarified_parameters::answers_schema()});

    tools.push(ToolDefinition{name:"narwhal_capabilities".into(),description:"Read the versioned capability manifest: catalog vs host admission, schema-generated modeling variants, digest, limits, blockers, local-review need. Read-only; no authority, no arbitrary commands.".into(),parameters:crate::capability_manifest::schema()});
    tools.push(crate::negative_space_design::definition());
    tools.push(crate::revolved_profile_design::definition());
    tools.push(ToolDefinition{name:"narwhal_compare_candidates".into(),description:"Compare two validated narwhal_model batches without executing, staging, or approving either; syntactic diff only.".into(),parameters:crate::candidate_diff::schema()});
    tools.push(ToolDefinition{name:"narwhal_curve_detail_page".into(),description:"Page curve homogeneous control points or openNURBS knots (2 end knots omitted). Pin subsequent pages with revision_token. Read-only.".into(),parameters:crate::curve_inspection::detail_page_schema()});
    tools.push(ToolDefinition{name:"narwhal_clearance_report".into(),description:"Measure exact minimum distances for 1-16 distinct object UUID pairs against a clearance threshold in document units. Zero means touching/overlapping, never a unified solid. Duplicate/self pairs, meshes and missing objects are refused.".into(),parameters:crate::clearance_report::schema()});
    tools.push(ToolDefinition{name:"narwhal_surface_samples".into(),description:"Sample up to 32 normalized (u,v) pairs on one untrimmed exact surface: points, raw dP/du & dP/dv, unit tangents, and normal. Read-only.".into(),parameters:crate::surface_inspection::samples_schema()});
    tools.push(ToolDefinition{name:"narwhal_section_curve_family".into(),description:"Compile 2..8 section curves (homogeneous [x*w,y*w,z*w,w], shared degree/openNURBS knots, translations) into a draft narwhal_model Batch. Draft only; never approves or applies.".into(),parameters:crate::section_curve_family::schema()});
    tools.push(ToolDefinition{name:"narwhal_loft_input_report".into(),description:"Read-only loft input report for 2..16 curve UUIDs in owner order: endpoints, closure, degree, sample orientation evidence, mixed/unavailable flags. Never reorders, reverses, moves seams or lofts.".into(),parameters:crate::loft_input_report::schema()});
    tools.push(crate::rail_pipe_design::definition());
    tools
}
pub fn frame_schema() -> Value {
    json!({"type":"object","properties":{"object_ids":{"type":"array","minItems":1,"maxItems":48,"uniqueItems":true,"items":{"type":"string","format":"uuid","minLength":36,"maxLength":36}},"view_direction":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":-1000000,"maximum":1000000},"description":"Optional nonzero direction FROM target TOWARD camera. [0,0,1] looks down from above; [1,-1,1] is an elevated oblique view. Chooses perspective inspection angle only, never rotates objects; omit to preserve current view."}},"required":["object_ids"],"additionalProperties":false})
}
pub fn validate_frame(args: &Map<String, Value>) -> Result<(), &'static str> {
    let ids = args
        .get("object_ids")
        .and_then(Value::as_array)
        .ok_or("invalid_frame_arguments")?;
    let mut unique = std::collections::HashSet::new();
    if args
        .keys()
        .any(|key| key != "object_ids" && key != "view_direction")
        || !(1..=48).contains(&ids.len())
        || ids
            .iter()
            .any(|id| id.as_str().is_none_or(|s| !uuid(s) || !unique.insert(s)))
    {
        return Err("invalid_frame_arguments");
    }
    if let Some(direction) = args.get("view_direction") {
        let vector: [f64; 3] =
            serde_json::from_value(direction.clone()).map_err(|_| "invalid_frame_arguments")?;
        crate::modeling::view_basis(vector).map_err(|_| "invalid_frame_arguments")?;
    }
    Ok(())
}
pub fn measurement_schema() -> Value {
    json!({"type":"object","properties":{"left":{"type":"string","format":"uuid","minLength":36,"maxLength":36},"right":{"type":"string","format":"uuid","minLength":36,"maxLength":36}},"required":["left","right"],"additionalProperties":false})
}
pub fn modeling_cancel_schema() -> Value {
    crate::modeling_cancel::mcp_schema()
}
pub fn validate_measurement(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.len() != 2
        || !["left", "right"]
            .iter()
            .all(|key| args.get(*key).and_then(Value::as_str).is_some_and(uuid))
    {
        return Err("invalid_measurement_arguments");
    }
    Ok(())
}
/// OURS (aidr): discoverable agent tools that the oversized FullCatalog
/// compatibility envelope omits so it stays within the provider's 24-tool
/// request ceiling. They remain in compact discovery, per-tool schema lookup
/// and explicit negotiated subsets; every consent/approval gate is unchanged.
/// Adding a specialist tool means listing it here, never raising the ceiling.
pub const SUBSET_ONLY_TOOLS: &[&str] = &[
    crate::capability_manifest::TOOL_NAME,
    "narwhal_save",
    "narwhal_save_as",
    "narwhal_open",
    "narwhal_import",
    "narwhal_compare_candidates",
    "narwhal_select",
    "narwhal_ui_state",
    "narwhal_object_attributes",
    "narwhal_sub_objects",
    "narwhal_history",
    "narwhal_blocks",
    "narwhal_block_instances",
    "narwhal_events_since",
    "narwhal_events_wait",
    "narwhal_show_panel",
    crate::ai_view::TOOL_NAME,
    "narwhal_curve_detail_page",
    "narwhal_clearance_report",
    "narwhal_surface_samples",
    "narwhal_section_curve_family",
    "narwhal_loft_input_report",
    "narwhal_context_pack",
    // #881: the model schema already embeds the complete operation schemas.
    "narwhal_operations",
    "narwhal_commands",
    // #1050: offered to the in-app provider by subset negotiation, never in the bounded
    // default envelope (MAX_SUBSET_TOOLS is not raised).
    "narwhal_draft",
    "narwhal_rail_pipe_design",
    "narwhal_reconcile_resume",
    "narwhal_surface_net_variation",
];

/// Current agent surface. Legacy Box/proposal/plan schemas remain available to
/// explicit compatibility callers, but must not constrain a new modeling agent.
pub fn agent_definitions() -> Vec<ToolDefinition> {
    definitions()
        .into_iter()
        .filter(|tool| {
            canonical(&tool.name).is_some()
                || matches!(
                    tool.name.as_str(),
                    "narwhal_export"
                        | "narwhal_save"
                        | "narwhal_save_as"
                        | "narwhal_open"
                        | "narwhal_import"
                        | "narwhal_model"
                        | "narwhal_revolved_profile_design"
                        | "narwhal_inspect"
                        | "narwhal_measure"
                        | "narwhal_capture_view"
                        | "narwhal_frame"
                        | "narwhal_view"
                        | "narwhal_select"
                        | "narwhal_show_panel"
                        | "narwhal_curve_samples"
                        | "narwhal_compare_curves"
                        | "narwhal_receipt_timeline"
                        | "narwhal_pinned_read"
                        | "narwhal_recipe_lineage"
                        | "narwhal_parameter_template"
                        | "narwhal_parameter_answers"
                        | "narwhal_capabilities"
                        | "narwhal_negative_space_design"
                        | "narwhal_compare_candidates"
                        | "narwhal_curve_detail_page"
                        | "narwhal_clearance_report"
                        | "narwhal_surface_samples"
                        | "narwhal_section_curve_family"
                        | "narwhal_loft_input_report"
                        // #1050: each has a complete in-app path (conversation.rs tool
                        // dispatch + ai_assistant plan kinds) and none mutates the document:
                        // draft/surface_net_variation are session-owned drafts,
                        // rail_pipe_design compiles an unexecuted packet, reconcile_resume
                        // is a read-only report.
                        | "narwhal_draft"
                        | "narwhal_rail_pipe_design"
                        | "narwhal_reconcile_resume"
                        | "narwhal_surface_net_variation"
                )
        })
        .collect()
}

/// Reuse the live agent catalog as the single source of truth for per-tool schema lookup.
pub fn agent_definition(name: &str) -> Option<ToolDefinition> {
    agent_definitions()
        .into_iter()
        .find(|tool| tool.name == name)
}

#[cfg(test)]
#[test]
fn current_agent_uses_general_batches_not_legacy_planner_gates() {
    let tools = agent_definitions();
    assert_eq!(tools.len(), 53);
    assert!(tools.iter().any(|t| t.name == "narwhal_pinned_read"));
    assert!(tools.iter().any(|t| t.name == "narwhal_capabilities"));
    assert!(tools.iter().any(|t| t.name == "narwhal_groups"));
    assert!(
        tools
            .iter()
            .any(|t| t.name == "narwhal_export" && t.parameters == crate::export_action::schema())
    );
    // aidr: every specialist tool merged into API12 stays in the discoverable
    // agent surface (outside the default envelope via SUBSET_ONLY_TOOLS).
    assert!(tools.iter().any(|t| t.name == "narwhal_compare_candidates"
        && t.parameters == crate::candidate_diff::schema()));
    for name in SUBSET_ONLY_TOOLS {
        assert!(tools.iter().any(|t| t.name == *name), "{name}");
    }
    let id = "00000000-0000-0000-0000-000000000001";
    assert!(validate_frame(&serde_json::from_value(json!({"object_ids":[id]})).unwrap()).is_ok());
    for bad in [
        json!({"object_ids":[]}),
        json!({"object_ids":[id,id]}),
        json!({"object_ids":["selected"]}),
        json!({"object_ids":[id],"path":"private"}),
        json!({"object_ids":vec![id;49]}),
    ] {
        assert_eq!(
            validate_frame(&serde_json::from_value(bad).unwrap()),
            Err("invalid_frame_arguments")
        );
    }
    assert!(
        tools
            .iter()
            .any(|t| t.name == "narwhal_model" && t.parameters == crate::modeling::schema())
    );
    assert!(tools.iter().any(|t| t.name == "narwhal_inspect"));
    assert!(tools.iter().any(|t| t.name == "narwhal_measure"));
    let args=serde_json::from_value(json!({"left":"00000000-0000-0000-0000-000000000001","right":"00000000-0000-0000-0000-000000000002"})).unwrap();
    assert!(validate_measurement(&args).is_ok());
    assert!(
        validate_measurement(
            &serde_json::from_value(json!({"left":"selected","right":"all"})).unwrap()
        )
        .is_err()
    );
    let mut arbitrary = args;
    arbitrary.insert("script".into(), json!("eval"));
    assert!(validate_measurement(&arbitrary).is_err());
    for name in [
        "narwhal_create_box",
        "narwhal_propose_circle",
        "narwhal_plan",
        "narwhal_verify",
    ] {
        assert!(!tools.iter().any(|t| t.name == name));
        assert!(
            definitions().iter().any(|t| t.name == name),
            "compatibility schema lost"
        );
    }
}

/// Most object UUIDs in one `narwhal.object_attributes` call.
pub const MAX_ATTRIBUTE_IDS: usize = 32;
/// Longest `narwhal.events_wait`, under the 5 seconds the MCP server gives one call (#1262).
pub const MAX_EVENT_WAIT_MS: u64 = 4000;

pub fn schema(name: &str) -> Value {
    if name == "narwhal.commands" {
        return crate::command_catalog::schema();
    }
    match name {
        "narwhal.object_summary" => {
            json!({"type":"object","properties":{"object_id":{"type":"string","format":"uuid","minLength":36,"maxLength":36}},"required":["object_id"],"additionalProperties":false})
        }
        "narwhal.objects"
        | "narwhal.layers"
        | "narwhal.groups"
        | "narwhal.blocks"
        | "narwhal.block_instances" => {
            json!({"type":"object","properties":{"offset":{"type":"integer","minimum":0,"maximum":10000},"limit":{"type":"integer","minimum":1,"maximum":32}},"required":["offset","limit"],"additionalProperties":false})
        }
        "narwhal.context_pack" => {
            // Selection only: requested IDs/read kinds/budget. No facts or
            // revision tags may be provider-supplied; the host gathers
            // trusted observations for exactly these IDs before assembly.
            json!({"type":"object","properties":{"object_ids":{"type":"array","minItems":1,"maxItems":64,"uniqueItems":true,"items":{"type":"string","format":"uuid","minLength":36,"maxLength":36}},"read_kinds":{"type":"array","maxItems":8,"items":{"type":"string","enum":["scalar","curve_detail","selection","layer"]}},"budget_bytes":{"type":"integer","minimum":64},"include_selection":{"type":"boolean"},"include_layer":{"type":"boolean"}},"required":["object_ids","budget_bytes"],"additionalProperties":false})
        }
        "narwhal.object_attributes" => {
            json!({"type":"object","properties":{"object_ids":{"type":"array","minItems":1,"maxItems":MAX_ATTRIBUTE_IDS,"uniqueItems":true,"items":{"type":"string","format":"uuid","minLength":36,"maxLength":36}}},"required":["object_ids"],"additionalProperties":false})
        }
        "narwhal.sub_objects" => {
            json!({"type":"object","properties":{"object_id":{"type":"string","format":"uuid","minLength":36,"maxLength":36},"kind":{"type":"string","enum":["faces","edges","vertices"]},"offset":{"type":"integer","minimum":0,"maximum":10000},"limit":{"type":"integer","minimum":1,"maximum":32}},"required":["object_id","kind","offset","limit"],"additionalProperties":false})
        }
        "narwhal.events_since" => {
            json!({"type":"object","properties":{"revision":{"type":"integer","minimum":0},"session":{"type":"string","minLength":36,"maxLength":36}},"required":["revision"],"additionalProperties":false})
        }
        "narwhal.events_wait" => {
            json!({"type":"object","properties":{"revision":{"type":"integer","minimum":0},"timeout_ms":{"type":"integer","minimum":0,"maximum":MAX_EVENT_WAIT_MS},"session":{"type":"string","minLength":36,"maxLength":36}},"required":["revision","timeout_ms"],"additionalProperties":false})
        }
        "narwhal.ui_state" => crate::ui_state::ui_state_schema(),
        _ => json!({"type":"object","properties":{},"additionalProperties":false}),
    }
}
/// The optional `session` of a change-feed read: the id an earlier reply gave.
fn event_session_ok(args: &Map<String, Value>) -> bool {
    args.get("session")
        .is_none_or(|s| s.as_str().is_some_and(|s| s.len() == 36))
}
pub fn uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
pub fn validate_read(name: &str, args: &Map<String, Value>) -> Result<(), &'static str> {
    if !READS.iter().any(|(n, _, _)| *n == name) {
        return Err("tool_not_allowed");
    }
    if name == "narwhal.commands" {
        return crate::command_catalog::validate(args);
    }
    let valid = match name {
        "narwhal.object_summary" => {
            args.len() == 1
                && args
                    .get("object_id")
                    .and_then(Value::as_str)
                    .is_some_and(uuid)
        }
        "narwhal.objects"
        | "narwhal.layers"
        | "narwhal.groups"
        | "narwhal.blocks"
        | "narwhal.block_instances" => {
            args.len() == 2
                && args
                    .get("offset")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n <= 10000)
                && args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| (1..=32).contains(&n))
        }
        "narwhal.sub_objects" => {
            args.len() == 4
                && args
                    .get("object_id")
                    .and_then(Value::as_str)
                    .is_some_and(uuid)
                && args
                    .get("kind")
                    .and_then(Value::as_str)
                    .is_some_and(|k| ["faces", "edges", "vertices"].contains(&k))
                && args
                    .get("offset")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n <= 10000)
                && args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| (1..=32).contains(&n))
        }
        "narwhal.context_pack" => {
            args.get("budget_bytes").and_then(Value::as_u64).is_some()
                && serde_json::from_value::<crate::context_pack::ContextPackSelection>(
                    Value::Object(args.clone()),
                )
                .map(|selection| selection.validate().is_ok())
                .unwrap_or(false)
        }
        "narwhal.events_since" => {
            args.len() == 1 + usize::from(args.contains_key("session"))
                && event_session_ok(args)
                && args.get("revision").is_some_and(Value::is_u64)
        }
        "narwhal.events_wait" => {
            args.len() == 2 + usize::from(args.contains_key("session"))
                && event_session_ok(args)
                && args.get("revision").is_some_and(Value::is_u64)
                && args
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .is_some_and(|ms| ms <= MAX_EVENT_WAIT_MS)
        }
        "narwhal.object_attributes" => {
            let mut seen = std::collections::HashSet::new();
            args.len() == 1
                && args
                    .get("object_ids")
                    .and_then(Value::as_array)
                    .is_some_and(|ids| {
                        (1..=MAX_ATTRIBUTE_IDS).contains(&ids.len())
                            && ids.iter().all(|id| {
                                id.as_str()
                                    .is_some_and(|s| uuid(s) && seen.insert(s.to_ascii_lowercase()))
                            })
                    })
        }
        _ => args.is_empty(),
    };
    if !valid {
        return Err("invalid_arguments");
    }
    Ok(())
}
pub fn validate(call: &ToolCall) -> Result<(), &'static str> {
    if call.name == "narwhal_capabilities" {
        return crate::capability_manifest::validate_args(&call.arguments);
    }
    if call.name == "narwhal_export" {
        return crate::export_action::validate(&call.arguments);
    }
    if matches!(
        call.name.as_str(),
        "narwhal_save" | "narwhal_save_as" | "narwhal_open" | "narwhal_import"
    ) {
        return crate::file_action::validate(&call.arguments);
    }
    if call.name == "narwhal_measure" {
        return validate_measurement(&call.arguments);
    }
    if call.name == crate::revolved_profile_design::TOOL_NAME {
        return crate::revolved_profile_design::parse(&call.arguments)?
            .compile(0.0)
            .map(|_| ());
    }
    if call.name == "narwhal_clearance_report" {
        return crate::clearance_report::validate(&call.arguments).map(|_| ());
    }
    if call.name == "narwhal_model" {
        let batch: crate::modeling::Batch =
            serde_json::from_value(Value::Object(call.arguments.clone()))
                .map_err(|_| "invalid_modeling_batch")?;
        return batch.validate(0.);
    }
    if call.name == crate::negative_space_design::TOOL_NAME {
        let design: crate::negative_space_design::NegativeSpaceDesign =
            serde_json::from_value(Value::Object(call.arguments.clone()))
                .map_err(|_| "invalid_negative_space_design")?;
        return design.compile(0.0).map(|_| ());
    }
    if call.name == "narwhal_curve_samples" {
        return crate::curve_inspection::validate_samples(&call.arguments);
    }
    if call.name == "narwhal_compare_curves" {
        return crate::curve_inspection::validate_compare(&call.arguments);
    }
    if call.name == "narwhal_receipt_timeline" {
        return crate::receipt_timeline::validate_arguments(&call.arguments);
    }
    if call.name == "narwhal_pinned_read" {
        return crate::pinned_reads::validate_tool_args(&call.arguments);
    }
    if call.name == "narwhal_recipe_lineage" {
        return crate::recipe_lineage::validate_arguments(&call.arguments);
    }
    if call.name == "narwhal_surface_net_variation" {
        return crate::surface_net_variation::validate(&call.arguments);
    }
    if call.name == "narwhal_reconcile_resume" {
        return crate::resume_reconciliation::validate_tool_arguments(&call.arguments);
    }
    if call.name == "narwhal_draft" {
        return crate::candidate_workspace::validate_call(&call.arguments);
    }
    if call.name == "narwhal_parameter_template" {
        return crate::clarified_parameters::validate_template_args(&call.arguments);
    }
    if call.name == "narwhal_parameter_answers" {
        return crate::clarified_parameters::validate_answers_args(&call.arguments);
    }
    if call.name == "narwhal_compare_candidates" {
        return crate::candidate_diff::validate_conversation_args(&call.arguments);
    }
    if call.name == "narwhal_curve_detail_page" {
        return crate::curve_inspection::validate_detail_page(&call.arguments);
    }
    if call.name == "narwhal_surface_samples" {
        return crate::surface_inspection::validate_samples(&call.arguments);
    }
    if call.name == "narwhal_section_curve_family" {
        return crate::section_curve_family::validate_args(&call.arguments);
    }
    if call.name == "narwhal_loft_input_report" {
        return crate::loft_input_report::validate_args(&call.arguments);
    }
    if call.name == "narwhal_rail_pipe_design" {
        return crate::rail_pipe_design::validate(&call.arguments);
    }
    if call.name == "narwhal_frame" {
        return validate_frame(&call.arguments);
    }
    if call.name == crate::ai_view::TOOL_NAME {
        return crate::ai_view::validate_args(&call.arguments);
    }
    if call.name == "narwhal_select" {
        return crate::ai_selection::validate_args(&call.arguments);
    }
    if call.name == "narwhal_show_panel" {
        return crate::ui_state::validate_show_panel_args(&call.arguments);
    }
    if call.name == "narwhal_capture_view" {
        return if call.arguments.is_empty() {
            Ok(())
        } else {
            Err("invalid_viewport_arguments")
        };
    }
    if call.name == "narwhal_inspect" {
        return validate_read("narwhal.object_summary", &call.arguments);
    }
    if call.name == "narwhal_verify" {
        let request: crate::verification::ToolRequest =
            serde_json::from_value(Value::Object(call.arguments.clone()))
                .map_err(|_| "invalid_verification_request")?;
        return request.validate();
    }
    if call.name == "narwhal_plan" {
        let plan: crate::plan::Plan = serde_json::from_value(Value::Object(call.arguments.clone()))
            .map_err(|_| "invalid_plan")?;
        return plan.validate();
    }
    if call.name == "narwhal_create_box" {
        let args: crate::box_action::BoxArgs =
            serde_json::from_value(Value::Object(call.arguments.clone()))
                .map_err(|_| "invalid_box_arguments")?;
        return args.validate();
    }
    if call.name == "narwhal_propose_circle" {
        let args: actions::CircleArgs =
            serde_json::from_value(Value::Object(call.arguments.clone()))
                .map_err(|_| "invalid_circle_arguments")?;
        return args.validate();
    }
    let name = canonical(&call.name).ok_or("unsupported_tool")?;
    validate_read(name, &call.arguments).map_err(|_| "invalid_tool_arguments")
}

/// Only Rust unit-test binaries can construct this catalog. No flag, JSON field,
/// feature, FFI export or environment variable enables it in normal builds.
#[cfg(test)]
pub(crate) fn primitive_fixture_definitions() -> Vec<ToolDefinition> {
    ["sphere", "cylinder", "cone"]
        .iter()
        .map(|kind| {
            let mut parameters = crate::actions::circle_schema();
            parameters["properties"]["radius"]["maximum"] = json!(1e6);
            parameters["properties"]["center"]["items"] =
                json!({"type":"number","minimum":-1e6,"maximum":1e6});
            if *kind != "sphere" {
                parameters["properties"]["height"] =
                    json!({"type":"number","exclusiveMinimum":0,"maximum":1e6});
                parameters["required"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("height"));
            }
            ToolDefinition {
                name: format!("narwhal_create_{kind}"),
                description: "TEST ONLY disabled primitive fixture".into(),
                parameters,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases_schemas_and_permissions_are_unambiguous() {
        let names: std::collections::HashSet<_> = READS.iter().map(|(n, _, _)| n).collect();
        let aliases: std::collections::HashSet<_> = READS.iter().map(|(_, a, _)| a).collect();
        assert_eq!(names.len(), 20);
        assert_eq!(aliases.len(), 20);
        assert!(
            validate_read(
                "narwhal.objects",
                json!({"offset":0,"limit":32}).as_object().unwrap()
            )
            .is_ok()
        );
        assert!(
            validate_read(
                "narwhal.groups",
                json!({"offset":0,"limit":32}).as_object().unwrap()
            )
            .is_ok()
        );
        assert!(
            validate_read(
                "narwhal.groups",
                json!({"offset":0,"limit":33}).as_object().unwrap()
            )
            .is_err()
        );
        assert!(
            validate_read(
                "narwhal.groups",
                json!({"offset":10001,"limit":1}).as_object().unwrap()
            )
            .is_err()
        );
        assert!(
            validate_read(
                "narwhal.layers",
                json!({"offset":false,"limit":32}).as_object().unwrap()
            )
            .is_err()
        );
        assert!(validate_read("narwhal.propose_circle", &Map::new()).is_err());
        assert!(validate_read("narwhal.execute", &Map::new()).is_err());
    }
}
