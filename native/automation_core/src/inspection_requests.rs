//! Central typed tool-effect classification and trusted local turn intent
//! policy for inspection-only conversational turns.
//!
//! Design choices here are OURS: `TurnIntent::Inspect` restricts a turn to
//! read-only metadata and exact geometry inspection tools, rejecting any
//! document, selection, viewport framing, capture, or export effect before
//! review staging — even when modeling mode is `Build`.

use crate::{catalog, provider::ToolDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Trusted local turn intent supplied by the host UI/session, never by
/// provider text, tool arguments, or imported capsules.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TurnIntent {
    /// Existing normal workflow: all agent tools offered subject to read
    /// consent and per-effect approval/mode gates.
    #[default]
    Normal,
    /// Inspection-only turn: only pure metadata and exact/sampled geometry
    /// reads are legal; all document, viewport, capture, and export effects
    /// are refused before staging even in Build mode.
    Inspect,
}

impl TurnIntent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Inspect => "inspect",
        }
    }
}

/// Central typed effect classification for every known CAD tool.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolEffectClass {
    /// Pure metadata/workspace reads (`catalog::READS`).
    MetadataRead,
    /// Authoritative/sampled geometry reads with zero document or view effect.
    GeometryRead,
    /// Active viewport selection or camera framing mutation (`narwhal_frame`).
    ViewportEffect,
    /// Viewport image capture and sharing (`narwhal_capture_view`).
    VisualCapture,
    /// Local file destination export (`narwhal_export`).
    FileExport,
    /// Document geometry creation, modification, or proposal staging.
    DocumentMutation,
}

impl ToolEffectClass {
    pub const fn is_read_only(self) -> bool {
        matches!(self, Self::MetadataRead | Self::GeometryRead)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MetadataRead => "metadata_read",
            Self::GeometryRead => "geometry_read",
            Self::ViewportEffect => "viewport_effect",
            Self::VisualCapture => "visual_capture",
            Self::FileExport => "file_export",
            Self::DocumentMutation => "document_mutation",
        }
    }
}

/// Suffix appended to provider workflow instructions on `TurnIntent::Inspect` turns.
pub const INSPECT_TURN_INSTRUCTIONS: &str = " Trusted local turn intent is INSPECT ONLY: do not request document edits, proposals, viewport framing, viewport captures, or exports. Use only the offered read-only metadata and exact geometry inspection tools; any effectful call will be refused with code inspection_only even in Build mode.";

/// Central typed classification of every known Narwhal tool.
/// Unknown tools return `None` and fail closed.
pub fn classify_tool(name: &str) -> Option<ToolEffectClass> {
    if catalog::canonical(name).is_some() {
        return Some(ToolEffectClass::MetadataRead);
    }
    match name {
        "narwhal_inspect"
        | "narwhal_measure"
        | "narwhal_curve_samples"
        | "narwhal_compare_curves"
        | "narwhal_verify"
        | "narwhal_plan"
        | "narwhal_pinned_read"
        | "narwhal_recipe_lineage" => Some(ToolEffectClass::GeometryRead),
        // OURS (aidr): tools added to the API12 catalog after #660 was written.
        "narwhal_loft_input_report" => Some(ToolEffectClass::GeometryRead),
        "narwhal_section_curve_family" => Some(ToolEffectClass::DocumentMutation),
        // misc2: a draft-only compiler, gated with the other batch authors under Inspect.
        "narwhal_rail_pipe_design" => Some(ToolEffectClass::DocumentMutation),
        "narwhal_surface_samples" => Some(ToolEffectClass::GeometryRead),
        "narwhal_clearance_report" => Some(ToolEffectClass::GeometryRead),
        "narwhal_curve_detail_page" => Some(ToolEffectClass::GeometryRead),
        "narwhal_select" => Some(ToolEffectClass::ViewportEffect),
        "narwhal_compare_candidates" => Some(ToolEffectClass::MetadataRead),
        "narwhal_receipt_timeline" | "narwhal_capabilities" | "narwhal_reconcile_resume" => {
            Some(ToolEffectClass::MetadataRead)
        }
        "narwhal_frame" | "narwhal_view" => Some(ToolEffectClass::ViewportEffect),
        "narwhal_show_panel" => Some(ToolEffectClass::ViewportEffect),
        "narwhal_capture_view" => Some(ToolEffectClass::VisualCapture),
        "narwhal_export" | "narwhal_save" | "narwhal_save_as" => Some(ToolEffectClass::FileExport),
        "narwhal_open" | "narwhal_import" => Some(ToolEffectClass::DocumentMutation),
        "narwhal_model"
        | "narwhal_create_box"
        | "narwhal_propose_circle"
        | "narwhal_create_sphere"
        | "narwhal_create_cylinder"
        | "narwhal_create_cone"
        | "narwhal_negative_space_design"
        | "narwhal_revolved_profile_design"
        | "narwhal_parameter_template"
        | "narwhal_parameter_answers"
        | "narwhal_surface_net_variation"
        | "narwhal_draft" => Some(ToolEffectClass::DocumentMutation),
        _ => None,
    }
}

/// Whether `tool_name` is legal under `intent`. Unknown tools fail closed.
pub fn allows_tool(intent: TurnIntent, tool_name: &str) -> bool {
    match intent {
        TurnIntent::Normal => classify_tool(tool_name).is_some(),
        TurnIntent::Inspect => classify_tool(tool_name).is_some_and(ToolEffectClass::is_read_only),
    }
}

/// Validate a tool name against the active turn intent.
/// Returns `Ok(())` when allowed, `Err("inspection_only")` for known effectful
/// tools on an `Inspect` turn, or `Err("unsupported_tool")` for unknown tools.
pub fn validate_call_for_intent(intent: TurnIntent, tool_name: &str) -> Result<(), &'static str> {
    if intent == TurnIntent::Normal {
        return Ok(());
    }
    match classify_tool(tool_name) {
        Some(effect) if effect.is_read_only() => Ok(()),
        Some(_) => Err("inspection_only"),
        None => Err("unsupported_tool"),
    }
}

/// Compute the agent tool definitions offered to the provider for `intent`.
/// Caller still enforces existing read consent (`allow_reads && include_selection`).
pub fn allowed_agent_definitions(intent: TurnIntent) -> Vec<ToolDefinition> {
    match intent {
        TurnIntent::Normal => catalog::agent_definitions(),
        TurnIntent::Inspect => catalog::agent_definitions()
            .into_iter()
            .filter(|tool| allows_tool(TurnIntent::Inspect, &tool.name))
            .collect(),
    }
}

/// Names of the legal agent tools offered for `intent`.
pub fn allowed_tool_names(intent: TurnIntent) -> Vec<String> {
    allowed_agent_definitions(intent)
        .into_iter()
        .map(|tool| tool.name)
        .collect()
}

const INSPECT_REFUSED_EFFECTS: [&str; 4] = [
    ToolEffectClass::ViewportEffect.as_str(),
    ToolEffectClass::VisualCapture.as_str(),
    ToolEffectClass::FileExport.as_str(),
    ToolEffectClass::DocumentMutation.as_str(),
];

/// Effect classes refused under `intent`.
pub const fn refused_effect_classes(intent: TurnIntent) -> &'static [&'static str] {
    match intent {
        TurnIntent::Normal => &[],
        TurnIntent::Inspect => &INSPECT_REFUSED_EFFECTS,
    }
}

/// Structured, deterministic refusal payload explaining why an effectful call
/// was rejected on an `Inspect` turn and listing remaining legal exact reads.
pub fn refusal_output(tool_name: &str) -> Value {
    let effect = classify_tool(tool_name).map_or("unknown", ToolEffectClass::as_str);
    json!({
        "code": "inspection_only",
        "applied": false,
        "document_mutated": false,
        "view_mutated": false,
        "intent": TurnIntent::Inspect.as_str(),
        "refused_tool": tool_name,
        "refused_effect": effect,
        "refused_effects": refused_effect_classes(TurnIntent::Inspect),
        "allowed_read_tools": allowed_tool_names(TurnIntent::Inspect),
        "guidance": "This turn has trusted local intent 'inspect'. Document, selection, viewport framing, capture, and export effects are refused even in Build mode. Use only legal read-only metadata or exact geometry inspection tools, or ask the user to start a normal turn."
    })
}

/// OURS: intersect the schema-session envelope with the trusted turn intent.
pub fn narrow_envelope(
    intent: TurnIntent,
    mut tools: Vec<crate::provider::ToolDefinition>,
    mut pin: crate::schema_sessions::TurnSchemaPin,
) -> (
    Vec<crate::provider::ToolDefinition>,
    crate::schema_sessions::TurnSchemaPin,
) {
    if intent == TurnIntent::Normal {
        return (tools, pin);
    }
    tools.retain(|tool| allows_tool(intent, &tool.name));
    pin.allowed_tools.retain(|name| allows_tool(intent, name));
    pin.tool_count = tools.len();
    (tools, pin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_catalog_tool_has_explicit_effect_class() {
        for tool in catalog::definitions() {
            assert!(
                classify_tool(&tool.name).is_some(),
                "unclassified catalog tool: {}",
                tool.name
            );
        }
        for tool in catalog::agent_definitions() {
            assert!(
                classify_tool(&tool.name).is_some(),
                "unclassified agent tool: {}",
                tool.name
            );
        }
        assert_eq!(classify_tool("narwhal_unknown_tool"), None);
        assert!(!allows_tool(TurnIntent::Inspect, "narwhal_unknown_tool"));
        assert!(!allows_tool(TurnIntent::Normal, "narwhal_unknown_tool"));
    }

    #[test]
    fn inspect_intent_allows_exact_reads_and_refuses_all_effects() {
        let normal = allowed_agent_definitions(TurnIntent::Normal);
        let inspect = allowed_agent_definitions(TurnIntent::Inspect);
        // API12 catalog (aidr): agent tools and their read-only subset.
        assert_eq!(normal.len(), 53);
        assert_eq!(inspect.len(), 34); // + narwhal_reconcile_resume (read-only report)
        for read_tool in [
            "narwhal_application_info",
            "narwhal_document_summary",
            "narwhal_selection_summary",
            "narwhal_object_summary",
            "narwhal_objects",
            "narwhal_layers",
            "narwhal_groups",
            "narwhal_object_attributes",
            "narwhal_sub_objects",
            "narwhal_history",
            "narwhal_blocks",
            "narwhal_block_instances",
            "narwhal_events_since",
            "narwhal_events_wait",
            "narwhal_workspace",
            "narwhal_components",
            "narwhal_operations",
            "narwhal_commands",
            "narwhal_inspect",
            "narwhal_measure",
            "narwhal_curve_samples",
            "narwhal_compare_curves",
            "narwhal_pinned_read",
            "narwhal_recipe_lineage",
            "narwhal_receipt_timeline",
            "narwhal_capabilities",
            "narwhal_compare_candidates",
        ] {
            assert!(
                inspect.iter().any(|t| t.name == read_tool),
                "missing legal read tool: {read_tool}"
            );
            assert_eq!(
                validate_call_for_intent(TurnIntent::Inspect, read_tool),
                Ok(())
            );
        }
        for effectful in [
            ("narwhal_model", ToolEffectClass::DocumentMutation),
            ("narwhal_frame", ToolEffectClass::ViewportEffect),
            ("narwhal_capture_view", ToolEffectClass::VisualCapture),
            ("narwhal_export", ToolEffectClass::FileExport),
            ("narwhal_save", ToolEffectClass::FileExport),
            ("narwhal_save_as", ToolEffectClass::FileExport),
            ("narwhal_open", ToolEffectClass::DocumentMutation),
            ("narwhal_import", ToolEffectClass::DocumentMutation),
            ("narwhal_create_box", ToolEffectClass::DocumentMutation),
            ("narwhal_propose_circle", ToolEffectClass::DocumentMutation),
            ("narwhal_create_cylinder", ToolEffectClass::DocumentMutation),
            (
                "narwhal_negative_space_design",
                ToolEffectClass::DocumentMutation,
            ),
            (
                "narwhal_revolved_profile_design",
                ToolEffectClass::DocumentMutation,
            ),
            (
                "narwhal_parameter_template",
                ToolEffectClass::DocumentMutation,
            ),
            (
                "narwhal_parameter_answers",
                ToolEffectClass::DocumentMutation,
            ),
            ("narwhal_draft", ToolEffectClass::DocumentMutation),
            (
                "narwhal_surface_net_variation",
                ToolEffectClass::DocumentMutation,
            ),
            ("narwhal_select", ToolEffectClass::ViewportEffect),
        ] {
            assert_eq!(classify_tool(effectful.0), Some(effectful.1));
            assert!(!inspect.iter().any(|t| t.name == effectful.0));
            assert_eq!(
                validate_call_for_intent(TurnIntent::Inspect, effectful.0),
                Err("inspection_only")
            );
            let refusal = refusal_output(effectful.0);
            assert_eq!(refusal["code"], "inspection_only");
            assert_eq!(refusal["applied"], false);
            assert_eq!(refusal["document_mutated"], false);
            assert_eq!(refusal["view_mutated"], false);
            assert_eq!(refusal["refused_tool"], effectful.0);
            assert_eq!(refusal["refused_effect"], effectful.1.as_str());
            assert_eq!(refusal["allowed_read_tools"].as_array().unwrap().len(), 34);
        }
        assert_eq!(
            validate_call_for_intent(TurnIntent::Inspect, "narwhal_nonexistent"),
            Err("unsupported_tool")
        );
    }
}
