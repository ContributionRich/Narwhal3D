//! Truthful, versioned current-session capability manifest.
//!
//! The manifest is a bounded READ projection of the live catalog. Action
//! variants, their fields and schema descriptions are generated from
//! [`crate::modeling::schema`] at call time; this module never maintains a
//! second hand-authored feature list. Catalog availability is reported
//! separately from host admission for the actual reader scope, and schema
//! admission is never presented as kernel acceptance of a particular input.
//!
//! The manifest carries no authority, credential, endpoint, document digest
//! or file destination. Its only digest is the public SHA-256 of the modeling
//! schema JSON itself.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

pub const SCHEMA: &str = "narwhal.ai.capability_manifest.v1";
pub const VERSION: u32 = 1;
pub const TOOL_NAME: &str = "narwhal_capabilities";
pub const MCP_TOOL_NAME: &str = "narwhal.capabilities";
pub const UNSUPPORTED_VERSION: &str = "capability_manifest_unsupported_version";

/// Which host reader is asking. `MetadataOnly` is the opt-in-free
/// metadata reader; `Modeling` is the explicitly opted-in modeling reader
/// (external MCP) or the in-app assistant surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReaderScope {
    #[default]
    MetadataOnly,
    Modeling,
}

/// Host hooks a modeling-admitted session relies on. A missing hook is a
/// named blocker for the affected entries, never an optimistic default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostHooks {
    pub modeling_review: bool,
    pub export_destination: bool,
    pub viewport_capture: bool,
    pub frame_view: bool,
    #[serde(default)]
    pub ui_state: bool,
    #[serde(default)]
    pub history: bool,
    #[serde(default)]
    pub object_attributes: bool,
    /// The change feed (#1262): `narwhal_events_since` and `narwhal_events_wait`.
    #[serde(default)]
    pub events: bool,
    #[serde(default)]
    pub sub_objects: bool,
    #[serde(default)]
    pub blocks: bool,
    #[serde(default)]
    pub show_panel: bool,
    #[serde(default)]
    pub file_actions: bool,
}
impl HostHooks {
    /// All hooks present. Call ONLY from a host that actually observed
    /// each hook in the current session; it is never a default for an
    /// unobserved host (omitted hooks must stay unavailable, see lib.rs).
    pub fn present() -> Self {
        Self {
            modeling_review: true,
            export_destination: true,
            viewport_capture: true,
            frame_view: true,
            ui_state: true,
            history: true,
            object_attributes: true,
            sub_objects: true,
            blocks: true,
            events: true,
            show_panel: true,
            file_actions: true,
        }
    }
    /// No modeling/UI hooks: the metadata-only reader attaches none of them.
    pub fn metadata_only() -> Self {
        Self {
            modeling_review: false,
            export_destination: false,
            viewport_capture: false,
            frame_view: false,
            ui_state: false,
            history: false,
            object_attributes: false,
            sub_objects: false,
            blocks: false,
            events: false,
            show_panel: false,
            file_actions: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ManifestRequest {
    pub scope: ReaderScope,
    pub hooks: HostHooks,
    /// Whether a modeling batch needs a separate local review decision in
    /// this session (Review mode) as opposed to a prior user-enabled Build
    /// authorization. Export destination choice and image-sharing consent
    /// stay independently required regardless of this flag.
    pub local_review_required: bool,
    pub expected_version: Option<u32>,
}
impl ManifestRequest {
    pub fn metadata_only() -> Self {
        Self {
            scope: ReaderScope::MetadataOnly,
            hooks: HostHooks::metadata_only(),
            local_review_required: false,
            expected_version: None,
        }
    }
    /// External MCP modeling: always locally reviewed per batch. The caller
    /// must supply hooks it actually observed in the current host session;
    /// there is deliberately no optimistic present-hooks default.
    pub fn modeling_review(hooks: HostHooks) -> Self {
        Self {
            scope: ReaderScope::Modeling,
            hooks,
            local_review_required: true,
            expected_version: None,
        }
    }
    /// In-app assistant with user-enabled Build mode. Build waives only the
    /// per-batch modeling review; export-destination choice and image-sharing
    /// consent stay independently required (see `manifest`). Hooks must be
    /// actually observed by the supplying host, never assumed.
    pub fn modeling_build(hooks: HostHooks) -> Self {
        Self {
            scope: ReaderScope::Modeling,
            hooks,
            local_review_required: false,
            expected_version: None,
        }
    }
}

/// Tool parameter schema for the capability read itself.
pub fn schema() -> Value {
    json!({"type":"object","properties":{"expected_version":{"type":"integer","minimum":1}},"required":[],"additionalProperties":false})
}

/// Validate capability-read arguments. Unknown argument shapes refuse with
/// `invalid_arguments`; a version other than the current one refuses with
/// [`UNSUPPORTED_VERSION`] so version skew never silently downgrades.
pub fn validate_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.keys().any(|key| key != "expected_version") {
        return Err("invalid_arguments");
    }
    if let Some(version) = args.get("expected_version") {
        let version = version.as_u64().ok_or("invalid_arguments")?;
        if version != u64::from(VERSION) {
            return Err(UNSUPPORTED_VERSION);
        }
    }
    Ok(())
}

fn modeling_variants(modeling_schema: &Value) -> Vec<Value> {
    modeling_schema["properties"]["steps"]["items"]["properties"]["action"]["oneOf"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn variant_by_op<'a>(variants: &'a [Value], op: &str) -> Option<&'a Value> {
    variants
        .iter()
        .find(|v| v["properties"]["op"]["const"] == op)
}

fn property<'a>(variant: &'a Value, name: &str) -> &'a Value {
    &variant["properties"][name]
}

/// Action variants generated from `modeling::schema`: op discriminator,
/// generated field/required lists, the verbatim variant schema, and the
/// separate-batch restriction the batch validator enforces for undo,
/// undo_to, create_layer, update_layer, create_group, update_group, ungroup, insert_block,
/// create_block and document_settings.
fn action_variants(
    modeling_schema: &Value,
    command_executable: bool,
    command_requires_review: bool,
    command_blockers: &[String],
) -> Vec<Value> {
    modeling_variants(modeling_schema)
        .iter()
        .map(|variant| {
            let op = variant["properties"]["op"]["const"]
                .as_str()
                .unwrap_or_default();
            let mut fields: Vec<&str> = variant["properties"]
                .as_object()
                .map(|props| {
                    props
                        .keys()
                        .map(String::as_str)
                        .filter(|name| *name != "op")
                        .collect()
                })
                .unwrap_or_default();
            fields.sort_unstable();
            let required: Vec<&str> = variant["required"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|name| *name != "op")
                        .collect()
                })
                .unwrap_or_default();
            let mut entry = json!({
                "op": op,
                "fields": fields,
                "required": required,
                "separate_batch_only": matches!(
                    op,
                    "undo" | "undo_to" | "create_layer" | "update_layer" | "create_group" | "update_group" | "ungroup" | "insert_block" | "create_block" | "document_settings"
                ),
                "schema": variant,
            });
            if let Some(description) = variant.get("description") {
                entry["description"] = description.clone();
            }
            if op == "undo_to" {
                // Asked locally every time: Build mode does not waive it (see Gate::stage).
                entry["requires_local_review"] = json!(true);
            }
            if op == "command" {
                entry["executable"] = json!(command_executable);
                entry["requires_local_review"] = json!(command_requires_review);
                entry["blockers"] = json!(command_blockers);
                entry["allowlisted_commands"] = crate::allowlisted_commands::manifest_entries();
            }
            entry
        })
        .collect()
}

/// Resource limits read out of the live modeling schema (never re-typed).
fn resource_limits(modeling_schema: &Value) -> Value {
    let variants = modeling_variants(modeling_schema);
    let bound = |variant: &Value, field: &str, key: &str| property(variant, field)[key].clone();
    let steps = modeling_schema["properties"]["steps"].clone();
    let loft = variant_by_op(&variants, "loft")
        .cloned()
        .unwrap_or(Value::Null);
    let join = variant_by_op(&variants, "join")
        .cloned()
        .unwrap_or(Value::Null);
    let curve = variant_by_op(&variants, "curve")
        .cloned()
        .unwrap_or(Value::Null);
    let nurbs = variant_by_op(&variants, "nurbs")
        .cloned()
        .unwrap_or(Value::Null);
    let surface = variant_by_op(&variants, "nurbs_surface")
        .cloned()
        .unwrap_or(Value::Null);
    let group = variant_by_op(&variants, "create_group")
        .cloned()
        .unwrap_or(Value::Null);
    let bevel = variant_by_op(&variants, "bevel")
        .cloned()
        .unwrap_or(Value::Null);
    let array = variant_by_op(&variants, "array")
        .cloned()
        .unwrap_or(Value::Null);
    json!({
        "steps_per_batch": steps["maxItems"],
        "loft_sections": {"minItems": bound(&loft, "sections", "minItems"), "maxItems": bound(&loft, "sections", "maxItems")},
        "join_sources": {"minItems": bound(&join, "sources", "minItems"), "maxItems": bound(&join, "sources", "maxItems")},
        "bevel_edges": {"minItems": bound(&bevel, "edges", "minItems"), "maxItems": bound(&bevel, "edges", "maxItems")},
        "interpolated_curve_points_max": bound(&curve, "points", "maxItems"),
        "nurbs_curve_points_max": bound(&nurbs, "points", "maxItems"),
        "nurbs_surface_rows_max": bound(&surface, "points", "maxItems"),
        "nurbs_surface_columns_max": property(&surface, "points")["items"]["maxItems"],
        "group_members_max": bound(&group, "object_ids", "maxItems"),
        "array_count": {"minimum": bound(&array, "count", "minimum"), "maximum": bound(&array, "count", "maximum")},
    })
}

/// Both NURBS knot conventions, taken verbatim from the schema descriptions
/// so the pinned wording cannot drift from the enforced validator.
fn knot_conventions(modeling_schema: &Value) -> Value {
    let variants = modeling_variants(modeling_schema);
    let description = |op: &str, field: &str| {
        variant_by_op(&variants, op)
            .map(|v| property(v, field)["description"].clone())
            .unwrap_or(Value::Null)
    };
    json!({
        "nurbs_curve_knots": description("nurbs", "knots"),
        "nurbs_curve_points": description("nurbs", "points"),
        "nurbs_surface_knots_u": description("nurbs_surface", "knots_u"),
        "nurbs_surface_knots_v": description("nurbs_surface", "knots_v"),
        "nurbs_surface_points": description("nurbs_surface", "points"),
        "homogeneous_coordinates": "homogeneous [x*w,y*w,z*w,w] with positive weights",
    })
}

const SCOPE_BLOCKER: &str = "modeling_reader_not_opted_in";

/// Build the in-app agent's manifest for one actual reader session: one entry per tool of
/// `catalog::agent_definitions`. Unknown `expected_version` refuses instead of returning a
/// downgraded manifest.
pub fn manifest(request: &ManifestRequest) -> Result<Value, &'static str> {
    let tools = crate::catalog::agent_definitions()
        .into_iter()
        .map(|t| (t.name, t.parameters))
        .collect();
    manifest_of(request, tools)
}

/// The external MCP server's manifest (#1597): one entry per tool the server advertises
/// in the scope -- `modeling::mcp_tool_names`, the same table `tools/list` and a host's
/// admission come from -- named `narwhal_<tool>`, with the schema `tools/list` gives it.
/// A poll companion (`*_result`, `model_cancel`) is admitted exactly when the tool it
/// polls is.
pub fn mcp_manifest(request: &ManifestRequest) -> Result<Value, &'static str> {
    let modeling = request.scope == ReaderScope::Modeling;
    let tools = crate::modeling::mcp_tool_names(modeling)
        .into_iter()
        .map(|name| {
            let schema = if name == MCP_TOOL_NAME {
                schema()
            } else if crate::catalog::READS.iter().any(|(n, _, _)| *n == name) {
                crate::catalog::schema(name)
            } else {
                crate::modeling::mcp_schema(name)
            };
            (mcp_entry_name(name), schema)
        })
        .collect();
    manifest_of(request, tools)
}

/// `narwhal.model_result` -> `narwhal_model_result`: the name an entry carries.
pub fn mcp_entry_name(mcp_name: &str) -> String {
    mcp_name.replacen('.', "_", 1)
}

/// The tool a poll companion belongs to: it is admitted exactly when that tool is.
fn polled_tool(name: &str) -> Option<&'static str> {
    Some(match name {
        "narwhal_model_result" | "narwhal_model_cancel" => "narwhal_model",
        "narwhal_capture_view_result" => "narwhal_capture_view",
        "narwhal_export_result" => "narwhal_export",
        "narwhal_file_action_result" => "narwhal_save",
        _ => return None,
    })
}

fn manifest_of(
    request: &ManifestRequest,
    tools: Vec<(String, Value)>,
) -> Result<Value, &'static str> {
    if request.expected_version.is_some_and(|v| v != VERSION) {
        return Err(UNSUPPORTED_VERSION);
    }
    let modeling_scope = request.scope == ReaderScope::Modeling;
    let local_review_required = request.local_review_required && modeling_scope;
    let modeling_schema = crate::modeling::schema();
    let scope_blocker = || vec![SCOPE_BLOCKER.to_string()];

    let mut blockers: BTreeSet<String> = BTreeSet::new();
    let mut modeling_available = false;
    let mut entries = Vec::new();
    for (name, parameters) in tools {
        let companion = polled_tool(&name);
        let rule = companion.unwrap_or(name.as_str());
        // (host_admitted, entry blockers, requires_local_review, kernel_refusal_possible)
        let (admitted, tool_blockers, requires_review, kernel_refusal_possible) = match rule {
            "narwhal_model" => {
                let tool_blockers = if !modeling_scope {
                    scope_blocker()
                } else if !request.hooks.modeling_review {
                    vec!["host_modeling_review_hook_unavailable".to_string()]
                } else {
                    Vec::new()
                };
                (
                    tool_blockers.is_empty(),
                    tool_blockers,
                    local_review_required,
                    true,
                )
            }
            "narwhal_export" => {
                let tool_blockers = if !modeling_scope {
                    scope_blocker()
                } else if !request.hooks.export_destination {
                    vec!["host_export_destination_hook_unavailable".to_string()]
                } else {
                    Vec::new()
                };
                // A NEW local destination choice is required on every
                // export call, independent of modeling review mode.
                (
                    tool_blockers.is_empty(),
                    tool_blockers,
                    modeling_scope,
                    false,
                )
            }
            "narwhal_save" | "narwhal_save_as" | "narwhal_open" | "narwhal_import" => {
                let tool_blockers = if !modeling_scope {
                    scope_blocker()
                } else if !request.hooks.file_actions {
                    vec!["host_file_action_hook_unavailable".to_string()]
                } else {
                    Vec::new()
                };
                let kernel = matches!(rule, "narwhal_open" | "narwhal_import");
                // Per-call local confirmation / file-picker consent is
                // always required regardless of modeling Build mode.
                (
                    tool_blockers.is_empty(),
                    tool_blockers,
                    modeling_scope,
                    kernel,
                )
            }
            "narwhal_capture_view" => {
                let tool_blockers = if !modeling_scope {
                    scope_blocker()
                } else if !request.hooks.viewport_capture {
                    vec!["host_viewport_capture_hook_unavailable".to_string()]
                } else {
                    Vec::new()
                };
                // Separate one-use local image-sharing consent per call.
                (
                    tool_blockers.is_empty(),
                    tool_blockers,
                    modeling_scope,
                    false,
                )
            }
            "narwhal_frame" | "narwhal_view" => {
                let tool_blockers = if !modeling_scope {
                    scope_blocker()
                } else if !request.hooks.frame_view {
                    vec!["host_frame_view_hook_unavailable".to_string()]
                } else {
                    Vec::new()
                };
                (tool_blockers.is_empty(), tool_blockers, false, false)
            }
            "narwhal_ui_state" => {
                let tool_blockers = if !request.hooks.ui_state {
                    vec!["host_ui_state_hook_unavailable".to_string()]
                } else {
                    Vec::new()
                };
                (tool_blockers.is_empty(), tool_blockers, false, false)
            }
            "narwhal_history" | "narwhal_object_attributes" => {
                let (served, blocker) = if rule == "narwhal_history" {
                    (request.hooks.history, "host_history_hook_unavailable")
                } else {
                    (
                        request.hooks.object_attributes,
                        "host_object_attributes_hook_unavailable",
                    )
                };
                let tool_blockers = if served {
                    Vec::new()
                } else {
                    vec![blocker.to_string()]
                };
                (served, tool_blockers, false, false)
            }
            "narwhal_sub_objects" => {
                let tool_blockers = if request.hooks.sub_objects {
                    Vec::new()
                } else {
                    vec!["host_sub_objects_hook_unavailable".to_string()]
                };
                (request.hooks.sub_objects, tool_blockers, false, false)
            }
            "narwhal_blocks" | "narwhal_block_instances" => {
                let tool_blockers = if request.hooks.blocks {
                    Vec::new()
                } else {
                    vec!["host_blocks_hook_unavailable".to_string()]
                };
                (request.hooks.blocks, tool_blockers, false, false)
            }
            "narwhal_events_since" | "narwhal_events_wait" => {
                let tool_blockers = if request.hooks.events {
                    Vec::new()
                } else {
                    vec!["host_events_hook_unavailable".to_string()]
                };
                (request.hooks.events, tool_blockers, false, false)
            }
            "narwhal_show_panel" => {
                let tool_blockers = if !modeling_scope {
                    scope_blocker()
                } else if !request.hooks.show_panel {
                    vec!["host_show_panel_hook_unavailable".to_string()]
                } else {
                    Vec::new()
                };
                (tool_blockers.is_empty(), tool_blockers, false, false)
            }
            "narwhal_inspect"
            | "narwhal_measure"
            | "narwhal_curve_samples"
            | "narwhal_compare_curves" => {
                let tool_blockers = if modeling_scope {
                    Vec::new()
                } else {
                    scope_blocker()
                };
                let kernel = matches!(rule, "narwhal_inspect" | "narwhal_measure");
                (tool_blockers.is_empty(), tool_blockers, false, kernel)
            }
            "narwhal_workspace" => {
                // Executable in both MetadataOnly and Modeling scopes; when
                // no viewport or UI snapshot exists, the response keeps the
                // missing fields explicitly unavailable instead of fabricating
                // a default World Top plane or fake view.
                (true, Vec::new(), false, false)
            }
            name if crate::catalog::canonical(name).is_some() || name == TOOL_NAME => {
                (true, Vec::new(), false, false)
            }
            // New modeling-reader tools are never metadata opt-in by default.
            _ => {
                let denied = if modeling_scope {
                    Vec::new()
                } else {
                    scope_blocker()
                };
                (denied.is_empty(), denied, false, false)
            }
        };
        // A poll or cancel never needs a review or the kernel of its own.
        let (requires_review, kernel_refusal_possible) = if companion.is_some() {
            (false, false)
        } else {
            (requires_review, kernel_refusal_possible)
        };
        for blocker in &tool_blockers {
            blockers.insert(blocker.clone());
        }
        let executable = admitted && tool_blockers.is_empty();
        if name == "narwhal_model" {
            modeling_available = executable;
        }
        let mut entry = json!({
            "name": name,
            "catalog_available": true,
            "host_admitted": admitted,
            "executable": executable,
            "requires_local_review": requires_review,
            "kernel_refusal_possible": kernel_refusal_possible,
            "blockers": tool_blockers,
            "schema": parameters,
        });
        if name == "narwhal_commands" {
            entry["read_only"] = json!(true);
        }
        if name == "narwhal_model" {
            entry["action_variants"] = json!(action_variants(
                &modeling_schema,
                executable,
                requires_review,
                &tool_blockers,
            ));
        }
        entries.push(entry);
    }

    let canonical_modeling =
        serde_json::to_string(&modeling_schema).map_err(|_| "capability_manifest_unavailable")?;
    Ok(json!({
        "schema": SCHEMA,
        "version": VERSION,
        "reader_scope": if modeling_scope { "modeling" } else { "metadata_only" },
        "read_only": !modeling_scope,
        "modeling_available": modeling_available,
        "arbitrary_command_support": false,
        "authority_carried": false,
        "schema_admission_is_not_kernel_acceptance": true,
        "schema_digest_algorithm": "sha256",
        "schema_digest": sha256_hex(canonical_modeling.as_bytes()),
        "local_review_required_for_modeling": local_review_required,
        "blockers": blockers.into_iter().collect::<Vec<_>>(),
        "resource_limits": resource_limits(&modeling_schema),
        "knot_conventions": knot_conventions(&modeling_schema),
        "entries": entries,
    }))
}

/// SHA-256 (FIPS 180-4) over bytes, hex-encoded. Local implementation: the
/// crate carries no digest dependency, and the manifest digest covers only
/// the public modeling schema JSON. Pinned against published vectors in the
/// wave30 tests.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (state, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *state = state.wrapping_add(value);
        }
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_published_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn metadata_only_manifest_never_marks_modeling_executable() {
        let value = manifest(&ManifestRequest::metadata_only()).unwrap();
        assert_eq!(value["read_only"], true);
        assert_eq!(value["modeling_available"], false);
        assert_eq!(value["reader_scope"], "metadata_only");
        for entry in value["entries"].as_array().unwrap() {
            assert_eq!(entry["catalog_available"], true);
            if entry["name"] == "narwhal_model" {
                assert_eq!(entry["host_admitted"], false);
                assert_eq!(entry["executable"], false, "{entry}");
                assert!(
                    entry["blockers"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|b| b == SCOPE_BLOCKER)
                );
            }
        }
    }
}
