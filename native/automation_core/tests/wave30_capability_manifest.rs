//! Wave 30: truthful, versioned current-session capability manifest.
//!
//! Acceptance pins: metadata-only readers are read-only with modeling
//! unavailable; opted-in readers expose current schemas (generated from
//! `modeling::schema`, never a second hand-authored list) without claiming
//! arbitrary command support; both NURBS knot conventions, the 48-step batch
//! cap and one-layer/group/undo separate-batch restrictions are pinned;
//! a missing host hook is a named blocker; unknown schema version refuses;
//! no authority, secret, local digest or file destination appears.

use narwhal_automation::capability_manifest::{
    self, HostHooks, ManifestRequest, ReaderScope, UNSUPPORTED_VERSION, VERSION,
};
use narwhal_automation::catalog;
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::modeling::{self, Batch};
use narwhal_automation::provider::{Provider, ToolCall};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

fn entry<'a>(manifest: &'a Value, name: &str) -> &'a Value {
    manifest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == name)
        .unwrap_or_else(|| panic!("no entry {name}"))
}

fn schema_variants() -> Vec<Value> {
    modeling::schema()["properties"]["steps"]["items"]["properties"]["action"]["oneOf"]
        .as_array()
        .unwrap()
        .clone()
}

fn batch_json(steps: Value) -> Batch {
    serde_json::from_value(json!({"label": "wave30", "steps": steps})).unwrap()
}

/// Mutation-sensitive fixture: marking every catalog entry executable (even
/// for metadata-only readers) must turn this test RED.
#[test]
fn metadata_only_manifest_is_read_only_with_modeling_unavailable() {
    let manifest = capability_manifest::manifest(&ManifestRequest::metadata_only()).unwrap();
    assert_eq!(manifest["schema"], "narwhal.ai.capability_manifest.v1");
    assert_eq!(manifest["version"], VERSION);
    assert_eq!(manifest["reader_scope"], "metadata_only");
    assert_eq!(manifest["read_only"], true);
    assert_eq!(manifest["modeling_available"], false);
    assert_eq!(manifest["arbitrary_command_support"], false);
    assert_eq!(manifest["authority_carried"], false);
    assert!(
        manifest["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "modeling_reader_not_opted_in")
    );

    for e in manifest["entries"].as_array().unwrap() {
        assert_eq!(e["catalog_available"], true, "{}", e["name"]);
    }
    let model = entry(&manifest, "narwhal_model");
    assert_eq!(model["host_admitted"], false);
    assert_eq!(
        model["executable"], false,
        "metadata-only must not execute modeling: {model}"
    );
    assert!(
        model["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "modeling_reader_not_opted_in")
    );
    for name in [
        "narwhal_inspect",
        "narwhal_measure",
        "narwhal_frame",
        "narwhal_view",
        "narwhal_curve_samples",
        "narwhal_compare_curves",
        "narwhal_export",
        "narwhal_save",
        "narwhal_save_as",
        "narwhal_open",
        "narwhal_import",
        "narwhal_capture_view",
    ] {
        let e = entry(&manifest, name);
        assert_eq!(e["host_admitted"], false, "{name}");
        assert_eq!(e["executable"], false, "{name}");
    }
    // Metadata reads themselves stay executable in this scope, even when hooks are absent.
    for name in [
        "narwhal_application_info",
        "narwhal_document_summary",
        "narwhal_workspace",
        "narwhal_objects",
        "narwhal_capabilities",
    ] {
        let e = entry(&manifest, name);
        assert_eq!(e["host_admitted"], true, "{name}");
        assert_eq!(e["executable"], true, "{name}");
        assert_eq!(e["requires_local_review"], false, "{name}");
        assert!(e["blockers"].as_array().unwrap().is_empty(), "{name}");
    }
    let modeling_no_hooks = capability_manifest::manifest(&ManifestRequest::modeling_review(
        HostHooks::metadata_only(),
    ))
    .unwrap();
    let ws = entry(&modeling_no_hooks, "narwhal_workspace");
    assert_eq!(ws["host_admitted"], true);
    assert_eq!(ws["executable"], true);
    assert_eq!(ws["requires_local_review"], false);
    assert!(ws["blockers"].as_array().unwrap().is_empty());
}

#[test]
fn modeling_manifest_generates_variants_from_live_schema() {
    let manifest =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    assert_eq!(manifest["reader_scope"], "modeling");
    assert_eq!(manifest["read_only"], false);
    assert_eq!(manifest["modeling_available"], true);
    assert_eq!(manifest["arbitrary_command_support"], false);

    let model = entry(&manifest, "narwhal_model");
    assert_eq!(model["host_admitted"], true);
    assert_eq!(model["executable"], true);
    assert_eq!(model["requires_local_review"], true);
    assert_eq!(model["kernel_refusal_possible"], true);
    assert_eq!(model["schema"], modeling::schema());

    let variants = model["action_variants"].as_array().unwrap();
    let schema_variants = schema_variants();
    assert_eq!(variants.len(), schema_variants.len());
    let mut manifest_ops = BTreeSet::new();
    for (generated, source) in variants.iter().zip(schema_variants.iter()) {
        let op = source["properties"]["op"]["const"].as_str().unwrap();
        assert_eq!(generated["op"], op);
        assert!(manifest_ops.insert(op.to_string()));
        // Fields are generated from the live schema properties, op excluded.
        let mut expected_fields: Vec<&str> = source["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .filter(|f| *f != "op")
            .collect();
        expected_fields.sort_unstable();
        let actual_fields: Vec<&str> = generated["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap())
            .collect();
        assert_eq!(actual_fields, expected_fields, "{op}");
        // The variant schema is carried verbatim from modeling::schema.
        assert_eq!(generated["schema"], *source, "{op}");
        for required in generated["required"].as_array().unwrap() {
            assert!(actual_fields.contains(&required.as_str().unwrap()), "{op}");
        }
    }
    // Independent expected discriminator set (34 current batch actions).
    let expected: BTreeSet<&str> = [
        "undo",
        "undo_to",
        "point",
        "circle",
        "curve",
        "nurbs",
        "nurbs_surface",
        "box",
        "sphere",
        "cylinder",
        "cone",
        "transform",
        "mirror",
        "array",
        "revolve",
        "pipe",
        "extrude",
        "boolean",
        "loft",
        "join",
        "cap",
        "bevel",
        "thickness",
        "outline",
        "offset_curve",
        "split_curve",
        "trim_curve",
        "attributes",
        "create_layer",
        "update_layer",
        "insert_block",
        "create_block",
        "document_settings",
        "create_group",
        "update_group",
        "ungroup",
        "command",
    ]
    .into_iter()
    .collect();
    assert_eq!(
        manifest_ops
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        expected
    );
}

#[test]
fn knot_conventions_and_limits_are_pinned_from_schema() {
    let manifest =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    let knots = &manifest["knot_conventions"];
    let curve = knots["nurbs_curve_knots"].as_str().unwrap();
    assert!(curve.contains("point_count+degree-1"), "{curve}");
    assert!(
        curve.contains("omit the two superfluous end knots"),
        "{curve}"
    );
    let surface_u = knots["nurbs_surface_knots_u"].as_str().unwrap();
    assert!(surface_u.contains("count_u+degree_u+1"), "{surface_u}");
    assert!(
        surface_u.contains("including BOTH superfluous end knots"),
        "{surface_u}"
    );
    let surface_v = knots["nurbs_surface_knots_v"].as_str().unwrap();
    assert!(surface_v.contains("count_v+degree_v+1"), "{surface_v}");
    assert!(
        knots["nurbs_surface_points"]
            .as_str()
            .unwrap()
            .contains("at most 256 total")
    );
    assert!(
        knots["homogeneous_coordinates"]
            .as_str()
            .unwrap()
            .contains("[x*w,y*w,z*w,w]")
    );

    let limits = &manifest["resource_limits"];
    assert_eq!(limits["steps_per_batch"], 48);
    assert_eq!(limits["steps_per_batch"], modeling::MAX_STEPS);
    assert_eq!(
        limits["steps_per_batch"],
        modeling::schema()["properties"]["steps"]["maxItems"]
    );
    assert_eq!(
        limits["loft_sections"],
        json!({"minItems": 2, "maxItems": 16})
    );
    assert_eq!(limits["nurbs_curve_points_max"], 64);
    assert_eq!(limits["nurbs_surface_rows_max"], 32);
    assert_eq!(limits["group_members_max"], modeling::MAX_GROUP_MEMBERS);
    assert_eq!(limits["array_count"], json!({"minimum": 2, "maximum": 64}));
}

#[test]
fn separate_batch_restrictions_are_pinned_and_enforced() {
    let manifest =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    let variants = entry(&manifest, "narwhal_model")["action_variants"]
        .as_array()
        .unwrap();
    for variant in variants {
        let op = variant["op"].as_str().unwrap();
        let expected = matches!(
            op,
            "undo"
                | "undo_to"
                | "create_layer"
                | "update_layer"
                | "create_group"
                | "update_group"
                | "ungroup"
                | "insert_block"
                | "create_block"
                | "document_settings"
        );
        assert_eq!(variant["separate_batch_only"], expected, "{op}");
    }
    // The validator behind the manifest still refuses mixed batches.
    let box_step = json!({"id":"b","name":"B","publish":true,"replace":null,
        "action":{"op":"box","origin":[0,0,0],"size":[1,1,1]}});
    let layer_step = json!({"id":"l","name":"L","publish":true,"replace":null,
        "action":{"op":"create_layer","name":"Details","parent_id":null,"color":null}});
    assert_eq!(
        batch_json(json!([box_step.clone(), layer_step])).validate(0.001),
        Err("create_layer_must_be_separate_batch")
    );
    let update_layer_step = json!({"id":"ul","name":"UL","publish":true,"replace":null,
        "action":{"op":"update_layer","layer_id":"00000000-0000-0000-0000-000000000001","name":"Details"}});
    assert_eq!(
        batch_json(json!([box_step.clone(), update_layer_step])).validate(0.001),
        Err("update_layer_must_be_separate_batch")
    );
    let group_step = json!({"id":"g","name":"G","publish":true,"replace":null,
        "action":{"op":"create_group","object_ids":["00000000-0000-0000-0000-000000000001"],"name":null}});
    assert_eq!(
        batch_json(json!([box_step, group_step])).validate(0.001),
        Err("create_group_must_be_separate_batch")
    );
    for (action, code) in [
        (
            json!({"op":"insert_block","definition":"Bolt","point":[0,0,0],"rotation_degrees":0,
                "axis":[0,0,1],"scale":[1,1,1]}),
            "insert_block_must_be_separate_batch",
        ),
        (
            json!({"op":"create_block","name":"Bolt","base_point":[0,0,0],
                "object_ids":["00000000-0000-0000-0000-000000000001"]}),
            "create_block_must_be_separate_batch",
        ),
    ] {
        let step = json!({"id":"k","name":"K","publish":true,"replace":null,"action":action});
        assert_eq!(batch_json(json!([step.clone()])).validate(0.001), Ok(()));
        let box_step = json!({"id":"b","name":"B","publish":true,"replace":null,
            "action":{"op":"box","origin":[0,0,0],"size":[1,1,1]}});
        assert_eq!(
            batch_json(json!([box_step, step])).validate(0.001),
            Err(code)
        );
    }
    let undo_step = json!({"id":"u","name":"U","publish":true,"replace":null,
        "action":{"op":"undo"}});
    let box_step = json!({"id":"b","name":"B","publish":true,"replace":null,
        "action":{"op":"box","origin":[0,0,0],"size":[1,1,1]}});
    assert_eq!(
        batch_json(json!([box_step, undo_step])).validate(0.001),
        Err("undo_must_be_separate_batch")
    );
    // And each restricted action alone in its own batch remains valid.
    assert!(
        batch_json(json!([
            json!({"id":"l","name":"L","publish":true,"replace":null,
        "action":{"op":"create_layer","name":"Details","parent_id":null,"color":null}})
        ]))
        .validate(0.001)
        .is_ok()
    );
}

#[test]
fn missing_host_hook_is_a_named_blocker() {
    let mut hooks = HostHooks::present();
    hooks.modeling_review = false;
    hooks.export_destination = false;
    let request = ManifestRequest {
        hooks,
        ..ManifestRequest::modeling_review(HostHooks::present())
    };
    let manifest = capability_manifest::manifest(&request).unwrap();
    assert_eq!(manifest["modeling_available"], false);
    let model = entry(&manifest, "narwhal_model");
    assert_eq!(model["executable"], false);
    assert!(
        model["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "host_modeling_review_hook_unavailable"),
        "{model}"
    );
    let export = entry(&manifest, "narwhal_export");
    assert_eq!(export["executable"], false);
    assert!(
        export["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "host_export_destination_hook_unavailable"),
        "{export}"
    );
    assert!(
        manifest["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "host_modeling_review_hook_unavailable")
    );
    // Catalog availability stays separately true.
    assert_eq!(model["catalog_available"], true);
}

#[test]
fn local_review_requirement_follows_mode_but_not_consent_tools() {
    let review =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    assert_eq!(review["local_review_required_for_modeling"], true);
    assert_eq!(
        entry(&review, "narwhal_model")["requires_local_review"],
        true
    );

    let build =
        capability_manifest::manifest(&ManifestRequest::modeling_build(HostHooks::present()))
            .unwrap();
    assert_eq!(build["local_review_required_for_modeling"], false);
    assert_eq!(
        entry(&build, "narwhal_model")["requires_local_review"],
        false
    );
    assert_eq!(entry(&build, "narwhal_model")["executable"], true);
    // Export destination choice and image consent remain local per call.
    assert_eq!(
        entry(&build, "narwhal_export")["requires_local_review"],
        true
    );
    assert_eq!(
        entry(&build, "narwhal_capture_view")["requires_local_review"],
        true
    );
}

#[test]
fn unknown_schema_version_refuses() {
    let mut request = ManifestRequest::modeling_review(HostHooks::present());
    request.expected_version = Some(VERSION);
    assert!(capability_manifest::manifest(&request).is_ok());
    request.expected_version = Some(VERSION + 1);
    assert_eq!(
        capability_manifest::manifest(&request),
        Err(UNSUPPORTED_VERSION)
    );
    request.expected_version = Some(0);
    assert_eq!(
        capability_manifest::manifest(&request),
        Err(UNSUPPORTED_VERSION)
    );

    let args = |v: Value| {
        let mut map = Map::new();
        map.insert("expected_version".into(), v);
        map
    };
    assert_eq!(capability_manifest::validate_args(&Map::new()), Ok(()));
    assert_eq!(capability_manifest::validate_args(&args(json!(1))), Ok(()));
    assert_eq!(
        capability_manifest::validate_args(&args(json!(99))),
        Err(UNSUPPORTED_VERSION)
    );
    assert_eq!(
        capability_manifest::validate_args(&args(json!("1"))),
        Err("invalid_arguments")
    );
    let mut bogus = Map::new();
    bogus.insert("execute".into(), json!(true));
    assert_eq!(
        capability_manifest::validate_args(&bogus),
        Err("invalid_arguments")
    );
    // Same refusal through the assistant catalog validation and MCP route.
    let call = ToolCall {
        id: "c1".into(),
        name: "narwhal_capabilities".into(),
        arguments: args(json!(99)),
    };
    assert_eq!(catalog::validate(&call), Err(UNSUPPORTED_VERSION));
    assert_eq!(
        modeling::validate_mcp("narwhal.capabilities", &args(json!(99))),
        Err(UNSUPPORTED_VERSION)
    );
    assert_eq!(
        modeling::validate_mcp("narwhal.capabilities", &Map::new()),
        Ok(())
    );
}

#[test]
fn schema_digest_is_sha256_of_modeling_schema_only() {
    // Published SHA-256 vectors pin the digest implementation independently.
    assert_eq!(
        capability_manifest::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let manifest =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    let canonical = serde_json::to_string(&modeling::schema()).unwrap();
    assert_eq!(
        manifest["schema_digest"],
        capability_manifest::sha256_hex(canonical.as_bytes())
    );
    assert_eq!(manifest["schema_digest_algorithm"], "sha256");
    assert_eq!(manifest["schema_digest"].as_str().unwrap().len(), 64);
}

#[test]
fn no_authority_secret_local_digest_or_destination_appears() {
    fn scan_keys(value: &Value, keys: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    keys.insert(key.clone());
                    scan_keys(child, keys);
                }
            }
            Value::Array(items) => items.iter().for_each(|v| scan_keys(v, keys)),
            _ => {}
        }
    }
    for request in [
        ManifestRequest::metadata_only(),
        ManifestRequest::modeling_review(HostHooks::present()),
        ManifestRequest::modeling_build(HostHooks::present()),
    ] {
        let manifest = capability_manifest::manifest(&request).unwrap();
        let mut keys = BTreeSet::new();
        scan_keys(&manifest, &mut keys);
        for forbidden in [
            "credential_env",
            "api_key",
            "apikey",
            "secret",
            "authorization",
            "password",
            "endpoint",
            "fingerprint",
            "destination",
            "ticket",
            "token",
            "local_digest",
        ] {
            assert!(
                !keys.contains(forbidden),
                "forbidden key {forbidden} in {keys:?}"
            );
        }
        let text = serde_json::to_string(&manifest).unwrap();
        for forbidden in ["credential_env", "TEST_KEY", "http://", "https://"] {
            assert!(!text.contains(forbidden), "forbidden text {forbidden}");
        }
    }
}

fn binding() -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture".into(),
            endpoint: "http://localhost/v1".into(),
            credential_env: "TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: "00000000000000000000000000000001".into(),
        allow_reads: true,
    }
}

fn raw_tool_call(id: &str, name: &str, arguments: &Value) -> String {
    json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,
        "tool_calls":[{"id":id,"type":"function","function":{"name":name,"arguments":arguments.to_string()}}]}}]})
    .to_string()
}

#[test]
fn assistant_route_resolves_capability_manifest() {
    let agent = catalog::agent_definitions();
    assert!(
        agent
            .iter()
            .any(|t| t.name == "narwhal_capabilities"
                && t.parameters == capability_manifest::schema())
    );
    assert!(
        catalog::definitions()
            .iter()
            .any(|t| t.name == "narwhal_capabilities")
    );

    let mut conv = Conversation::new(1, binding()).unwrap();
    let ready = conv
        .begin(
            binding(),
            Some("What can you do?".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let complete = conv.complete(
        token.clone(),
        binding(),
        Some(raw_tool_call("cap1", "narwhal_capabilities", &json!({}))),
        None,
    );
    assert_eq!(complete["status"], "tool_calls", "{complete}");
    let resolved = conv.resolve_call(&token, binding(), "cap1").unwrap();
    assert_eq!(resolved["kind"], "result");
    let output = &resolved["output"];
    assert_eq!(output["schema"], capability_manifest::SCHEMA);
    assert_eq!(output["version"], VERSION);
    assert_eq!(output["reader_scope"], "modeling");
    // Real in-app consumer: Rust core observes no Python UI hooks, so it must
    // report modeling unavailable with named blockers, never optimistic
    // present hooks. (Default mode is Review, hence local review required.)
    assert_eq!(output["modeling_available"], false);
    assert_eq!(output["local_review_required_for_modeling"], true);
    let model = entry(output, "narwhal_model");
    assert_eq!(model["host_admitted"], false);
    assert_eq!(model["executable"], false);
    assert!(
        model["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "host_modeling_review_hook_unavailable"),
        "{model}"
    );
    conv.cancel();
}

#[test]
fn typed_dispatch_op_returns_manifest_and_refuses_unknown_version() {
    fn exchange(payload: &Value) -> Value {
        let raw = serde_json::to_vec(payload).unwrap();
        let mut out = vec![0u8; 524_288];
        // SAFETY: test-owned nonoverlapping buffers satisfy the FFI contract.
        let size = unsafe {
            narwhal_automation::narwhal_workflow_json(
                0,
                raw.as_ptr(),
                raw.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert!(size > 0, "dispatch failed for {payload}");
        serde_json::from_slice(&out[..size as usize]).unwrap()
    }
    let ok = exchange(&json!({"op": "capability_manifest", "scope": "metadata_only"}));
    assert_eq!(ok["status"], "capability_manifest");
    assert_eq!(ok["manifest"]["reader_scope"], "metadata_only");
    assert_eq!(ok["manifest"]["modeling_available"], false);
    assert_eq!(entry(&ok["manifest"], "narwhal_model")["executable"], false);

    // Modeling scope with hooks omitted: the caller observed no actual host,
    // so the FFI consumer must refuse with named blockers, not assume hooks.
    let modeling =
        exchange(&json!({"op": "capability_manifest", "scope": "modeling", "expected_version": 1}));
    assert_eq!(modeling["manifest"]["modeling_available"], false);
    assert_eq!(
        entry(&modeling["manifest"], "narwhal_model")["requires_local_review"],
        true
    );
    assert!(
        entry(&modeling["manifest"], "narwhal_model")["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "host_modeling_review_hook_unavailable")
    );

    let refused = exchange(
        &json!({"op": "capability_manifest", "scope": "modeling", "expected_version": 99}),
    );
    assert_eq!(refused["status"], "failed");
    assert_eq!(refused["code"], UNSUPPORTED_VERSION);

    let unknown_scope = exchange(&json!({"op": "capability_manifest", "scope": "everything"}));
    assert_eq!(unknown_scope["status"], "failed");
}

#[test]
fn manifest_entries_cover_agent_surface_exactly() {
    let manifest =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    let names: Vec<&str> = manifest["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    let agent_defs = catalog::agent_definitions();
    let agent_names: Vec<&str> = agent_defs.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, agent_names);
    assert_eq!(names.len(), 50);
    // No arbitrary command surface is exposed.
    assert!(
        !names
            .iter()
            .any(|n| n.contains("execute") || n.contains("shell") || n.contains("script"))
    );
    let _ = ReaderScope::MetadataOnly;
}

/// Pending maintainer regression: the REAL production consumers (FFI typed
/// dispatch used by both Python readers, and the in-app Conversation
/// resolve_call) must refuse modeling with named blockers when they supply
/// no observed host hooks, and must admit it only from observed hooks.
/// Build mode never substitutes for export-destination or image consent.
#[test]
fn capability_manifest_real_consumers_missing_hooks_refuse() {
    fn ffi_exchange(payload: &Value) -> Value {
        let raw = serde_json::to_vec(payload).unwrap();
        let mut out = vec![0u8; 524_288];
        // SAFETY: test-owned nonoverlapping buffers satisfy the FFI contract.
        let size = unsafe {
            narwhal_automation::narwhal_workflow_json(
                0,
                raw.as_ptr(),
                raw.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert!(size > 0, "dispatch failed for {payload}");
        serde_json::from_slice(&out[..size as usize]).unwrap()
    }
    fn has_blocker(manifest: &Value, name: &str, blocker: &str) -> bool {
        entry(manifest, name)["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == blocker)
    }
    // (tool, its missing-hook blocker) for every hook-gated entry.
    let gated = [
        ("narwhal_model", "host_modeling_review_hook_unavailable"),
        ("narwhal_export", "host_export_destination_hook_unavailable"),
        ("narwhal_save", "host_file_action_hook_unavailable"),
        ("narwhal_save_as", "host_file_action_hook_unavailable"),
        ("narwhal_open", "host_file_action_hook_unavailable"),
        ("narwhal_import", "host_file_action_hook_unavailable"),
        (
            "narwhal_capture_view",
            "host_viewport_capture_hook_unavailable",
        ),
        ("narwhal_frame", "host_frame_view_hook_unavailable"),
        ("narwhal_view", "host_frame_view_hook_unavailable"),
    ];
    let unavailable_hooks = json!({
        "modeling_review": false,
        "export_destination": false,
        "viewport_capture": false,
        "frame_view": false,
        "file_actions": false,
    });

    // 1. FFI consumer with modeling scope but hooks omitted (unobserved):
    //    every gated entry refuses by name; catalog stays available and
    //    metadata reads stay executable.
    for payload in [
        json!({"op": "capability_manifest", "scope": "modeling"}),
        json!({"op": "capability_manifest", "scope": "modeling",
               "hooks": unavailable_hooks}),
    ] {
        let ok = ffi_exchange(&payload);
        assert_eq!(ok["status"], "capability_manifest", "{payload}");
        let manifest = &ok["manifest"];
        assert_eq!(manifest["reader_scope"], "modeling", "{payload}");
        assert_eq!(manifest["modeling_available"], false, "{payload}");
        for (name, blocker) in gated {
            let e = entry(manifest, name);
            assert_eq!(e["host_admitted"], false, "{name} {payload}");
            assert_eq!(e["executable"], false, "{name} {payload}");
            assert_eq!(e["catalog_available"], true, "{name}");
            assert!(has_blocker(manifest, name, blocker), "{name} {payload}");
        }
        let caps = entry(manifest, "narwhal_capabilities");
        assert_eq!(caps["executable"], true, "metadata read stays open");
    }

    // 2. In-app consumer (Conversation resolve_call): Rust core observes no
    //    Python UI hooks, so the same named refusal, never present assumed.
    let mut conv = Conversation::new(1, binding()).unwrap();
    let ready = conv
        .begin(
            binding(),
            Some("What can you do?".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let complete = conv.complete(
        token.clone(),
        binding(),
        Some(raw_tool_call("cap2", "narwhal_capabilities", &json!({}))),
        None,
    );
    assert_eq!(complete["status"], "tool_calls", "{complete}");
    let resolved = conv.resolve_call(&token, binding(), "cap2").unwrap();
    let output = &resolved["output"];
    assert_eq!(output["schema"], capability_manifest::SCHEMA);
    assert_eq!(output["modeling_available"], false);
    for (name, blocker) in gated {
        let e = entry(output, name);
        assert_eq!(e["executable"], false, "in-app {name}");
        assert!(has_blocker(output, name, blocker), "in-app {name}");
    }
    conv.cancel();

    // 3. Observed-hooks counterpart through the same FFI consumer: a host
    //    that actually observed all hooks is admitted. In Build
    //    (local_review_required=false) modeling needs no per-batch review,
    //    but export destination and image consent remain local per call.
    let present_hooks = json!({
        "modeling_review": true,
        "export_destination": true,
        "viewport_capture": true,
        "frame_view": true,
        "file_actions": true,
    });
    let build = ffi_exchange(&json!({
        "op": "capability_manifest", "scope": "modeling",
        "hooks": present_hooks, "local_review_required": false,
    }));
    let manifest = &build["manifest"];
    assert_eq!(manifest["modeling_available"], true, "{build}");
    assert_eq!(manifest["local_review_required_for_modeling"], false);
    assert_eq!(entry(manifest, "narwhal_model")["executable"], true);
    assert_eq!(
        entry(manifest, "narwhal_model")["requires_local_review"],
        false
    );
    assert_eq!(
        entry(manifest, "narwhal_export")["requires_local_review"],
        true,
        "Build never substitutes for a NEW export destination choice"
    );
    for file_tool in [
        "narwhal_save",
        "narwhal_save_as",
        "narwhal_open",
        "narwhal_import",
    ] {
        assert_eq!(
            entry(manifest, file_tool)["requires_local_review"],
            true,
            "Build never substitutes for per-call local consent on {file_tool}"
        );
    }
    assert_eq!(
        entry(manifest, "narwhal_capture_view")["requires_local_review"],
        true,
        "Build never substitutes for one-use image-sharing consent"
    );

    // 4. Build with the destination/capture hooks actually missing: modeling
    //    stays admitted, but export/capture still refuse by name.
    let mut partial_hooks = present_hooks.clone();
    partial_hooks["export_destination"] = json!(false);
    partial_hooks["viewport_capture"] = json!(false);
    partial_hooks["file_actions"] = json!(false);
    let partial = ffi_exchange(&json!({
        "op": "capability_manifest", "scope": "modeling",
        "hooks": partial_hooks, "local_review_required": false,
    }));
    let manifest = &partial["manifest"];
    assert_eq!(entry(manifest, "narwhal_model")["executable"], true);
    for (name, blocker) in [
        ("narwhal_export", "host_export_destination_hook_unavailable"),
        ("narwhal_save", "host_file_action_hook_unavailable"),
        ("narwhal_save_as", "host_file_action_hook_unavailable"),
        ("narwhal_open", "host_file_action_hook_unavailable"),
        ("narwhal_import", "host_file_action_hook_unavailable"),
        (
            "narwhal_capture_view",
            "host_viewport_capture_hook_unavailable",
        ),
    ] {
        let e = entry(manifest, name);
        assert_eq!(e["executable"], false, "Build+missing hook {name}");
        assert!(has_blocker(manifest, name, blocker), "{name}");
    }
}

#[test]
fn new_modeling_tools_are_not_advertised_as_metadata_authority() {
    let manifest = narwhal_automation::capability_manifest::manifest(
        &narwhal_automation::capability_manifest::ManifestRequest::metadata_only(),
    )
    .unwrap();
    for name in [
        "narwhal_parameter_template",
        "narwhal_parameter_answers",
        "narwhal_receipt_timeline",
        "narwhal_pinned_read",
        "narwhal_recipe_lineage",
    ] {
        let entry = manifest["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name)
            .unwrap();
        assert_eq!(entry["executable"], false, "{name}");
        assert!(
            entry["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "modeling_reader_not_opted_in")
        );
    }
}

#[test]
fn curve_ops_variants_are_registered_in_manifest_with_truthful_blockers() {
    let blocked = capability_manifest::manifest(&ManifestRequest::metadata_only()).unwrap();
    let blocked_model = entry(&blocked, "narwhal_model");
    assert_eq!(blocked_model["executable"], false);
    assert!(
        blocked_model["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "modeling_reader_not_opted_in")
    );
    let blocked_variants: BTreeSet<&str> = blocked_model["action_variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["op"].as_str().unwrap())
        .collect();
    for op in ["offset_curve", "split_curve", "trim_curve"] {
        assert!(
            blocked_variants.contains(op),
            "missing {op} in metadata manifest"
        );
    }

    let admitted =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    let admitted_model = entry(&admitted, "narwhal_model");
    assert_eq!(admitted_model["executable"], true);
    let by_op: std::collections::BTreeMap<&str, &Value> = admitted_model["action_variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v["op"].as_str().unwrap(), v))
        .collect();
    assert_eq!(
        by_op["offset_curve"]["required"],
        json!(["distance", "plane_normal", "source"])
    );
    assert_eq!(
        by_op["split_curve"]["required"],
        json!(["parameters", "source"])
    );
    assert_eq!(
        by_op["trim_curve"]["required"],
        json!(["cutter", "keep_point", "source"])
    );
}
