// SPDX-License-Identifier: GPL-3.0-or-later
//! Policy, review-binding, Undo, cancellation, MCP, and C ABI integration tests
//! for `update_layer` (rename, color, visibility, lock, make_current).
//!
//! Public crate API only; no Blender, host SDK, or mocks.

use narwhal_automation::candidate_diff;
use narwhal_automation::capability_manifest::{self, HostHooks, ManifestRequest};
use narwhal_automation::conversation::Token;
use narwhal_automation::impact_report::{self, ImpactKind};
use narwhal_automation::modeling::{self, Action, Batch, Context, Gate, Mode, Ticket};
use narwhal_automation::narwhal_workflow_json;
use narwhal_automation::scoped_authority::{ScopeGrantSpec, is_supported_operation};
use narwhal_automation::workspace::{NamedLayerRow, UpdateLayerInput, validate_update_layer};
use serde_json::{Map, Value, json};

const ROOT: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const CHILD: &str = "bbbbbbbb-0000-0000-0000-000000000002";
const SIBLING: &str = "cccccccc-0000-0000-0000-000000000003";
const OTHER_ROOT: &str = "dddddddd-0000-0000-0000-000000000004";
const MISSING: &str = "eeeeeeee-0000-0000-0000-000000000005";
const NIL: &str = "00000000-0000-0000-0000-000000000000";

fn context(undo_top_serial: u64) -> Context {
    Context {
        document_session: "doc".into(),
        fingerprint: "a".repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial,
    }
}

fn owner() -> Token {
    Token {
        conversation: 1,
        generation: 1,
        request: 1,
    }
}

fn ticket(v: &Value) -> Ticket {
    serde_json::from_value(v["ticket"].clone()).unwrap()
}

fn update_layer_batch(action: Value) -> Batch {
    serde_json::from_value(json!({
        "label": "Update layer",
        "steps": [{
            "id": "edit_layer",
            "name": "Update layer",
            "publish": true,
            "replace": null,
            "action": action,
        }]
    }))
    .unwrap()
}

fn abi_call(payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut out = vec![0u8; 524_288];
    let n =
        unsafe { narwhal_workflow_json(0, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len()) };
    assert!(n > 0, "narwhal_workflow_json failed with {n}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

#[test]
fn update_layer_schema_separate_batch_and_stateless_refusals() {
    // Optional fields may be either null or omitted in JSON; both preserve existing values.
    assert_eq!(
        update_layer_batch(json!({
            "op": "update_layer",
            "layer_id": ROOT,
            "name": "Hull",
            "color": null,
            "visible": null,
            "locked": null,
            "make_current": null,
        }))
        .validate(0.001),
        Ok(())
    );
    assert_eq!(
        update_layer_batch(json!({
            "op": "update_layer",
            "layer_id": CHILD,
            "visible": false,
            "locked": true,
        }))
        .validate(0.001),
        Ok(())
    );
    assert_eq!(
        update_layer_batch(json!({
            "op": "update_layer",
            "layer_id": CHILD,
            "make_current": true,
        }))
        .validate(0.001),
        Ok(())
    );

    // Mixing with another step, publish=false, or replace=Some(...) is refused.
    let mixed: Batch = serde_json::from_value(json!({
        "label": "Mixed",
        "steps": [
            {"id": "l", "name": "Layer", "publish": true, "replace": null,
             "action": {"op": "update_layer", "layer_id": ROOT, "name": "Hull"}},
            {"id": "p", "name": "Point", "publish": true, "replace": null,
             "action": {"op": "point", "point": [0, 0, 0]}}
        ]
    }))
    .unwrap();
    assert_eq!(
        mixed.validate(0.001),
        Err("update_layer_must_be_separate_batch")
    );

    let mut unpublished = update_layer_batch(json!({
        "op": "update_layer",
        "layer_id": ROOT,
        "name": "Hull",
    }));
    unpublished.steps[0].publish = false;
    assert_eq!(
        unpublished.validate(0.001),
        Err("update_layer_must_be_separate_batch")
    );

    let mut replacing = update_layer_batch(json!({
        "op": "update_layer",
        "layer_id": ROOT,
        "name": "Hull",
    }));
    replacing.steps[0].replace = Some(ROOT.into());
    assert_eq!(
        replacing.validate(0.001),
        Err("update_layer_must_be_separate_batch")
    );

    // Empty no-op (all optional fields absent or null, or make_current: false alone) is refused.
    for noop in [
        json!({"op": "update_layer", "layer_id": ROOT}),
        json!({
            "op": "update_layer",
            "layer_id": ROOT,
            "name": null,
            "color": null,
            "visible": null,
            "locked": null,
            "make_current": null,
        }),
        json!({
            "op": "update_layer",
            "layer_id": ROOT,
            "make_current": false,
        }),
    ] {
        assert_eq!(
            update_layer_batch(noop).validate(0.001),
            Err("empty_layer_update")
        );
    }

    // Invalid UUID, nil UUID, bad names, and invalid make_current+visible/locked are refused by name.
    assert_eq!(
        update_layer_batch(json!({"op": "update_layer", "layer_id": NIL, "name": "Ok"}))
            .validate(0.001),
        Err("invalid_layer_id")
    );
    assert_eq!(
        update_layer_batch(json!({"op": "update_layer", "layer_id": "not-uuid", "name": "Ok"}))
            .validate(0.001),
        Err("invalid_layer_id")
    );
    for bad_name in [
        "",
        "   ",
        " Lead",
        "Trail ",
        "A\nB",
        "A::B",
        &"x".repeat(97),
    ] {
        assert_eq!(
            update_layer_batch(json!({"op": "update_layer", "layer_id": ROOT, "name": bad_name}))
                .validate(0.001),
            Err("invalid_layer_name"),
            "{bad_name:?}"
        );
    }
    assert_eq!(
        update_layer_batch(json!({
            "op": "update_layer",
            "layer_id": CHILD,
            "visible": false,
            "make_current": true,
        }))
        .validate(0.001),
        Err("current_layer_cannot_be_hidden")
    );
    assert_eq!(
        update_layer_batch(json!({
            "op": "update_layer",
            "layer_id": CHILD,
            "locked": true,
            "make_current": true,
        }))
        .validate(0.001),
        Err("current_layer_cannot_be_locked")
    );

    // Invalid colors and out-of-scope reparent/delete fields are rejected by schema deserialization.
    for forbidden in [
        json!({"op": "update_layer", "layer_id": ROOT, "name": "X", "parent_id": CHILD}),
        json!({"op": "update_layer", "layer_id": ROOT, "name": "X", "reparent": CHILD}),
        json!({"op": "update_layer", "layer_id": ROOT, "name": "X", "delete": true}),
        json!({"op": "update_layer", "layer_id": ROOT, "color": [256, 0, 0]}),
        json!({"op": "update_layer", "layer_id": ROOT, "color": [1, 2]}),
        json!({"op": "update_layer", "layer_id": ROOT, "color": "red"}),
    ] {
        assert!(serde_json::from_value::<Action>(forbidden).is_err());
    }
}

#[test]
fn c_abi_validate_update_layer_enforces_sibling_uniqueness_and_current_layer_rules() {
    let layers = json!([
        {"id": ROOT, "name": "Default", "parent_id": null, "visible": true, "locked": false},
        {"id": CHILD, "name": "Details", "parent_id": ROOT, "visible": true, "locked": false},
        {"id": SIBLING, "name": "HiddenLocked", "parent_id": ROOT, "visible": false, "locked": true},
        {"id": OTHER_ROOT, "name": "Archive", "parent_id": null, "visible": true, "locked": false}
    ]);

    // Valid rename + recolor + make_current on a visible unlocked child.
    let ok = abi_call(json!({
        "op": "validate_update_layer",
        "layers": layers,
        "current_layer_id": ROOT,
        "layer_id": CHILD,
        "name": "Annotations",
        "color": [12, 34, 56],
        "make_current": true,
    }));
    assert_eq!(ok["status"], "update_layer_validated");
    assert_eq!(ok["plan"]["layer_id"], CHILD);
    assert_eq!(ok["plan"]["name"], "Annotations");
    assert_eq!(ok["plan"]["color"], json!([12, 34, 56]));
    assert_eq!(ok["plan"]["is_current"], true);
    assert_eq!(ok["plan"]["make_current"], true);

    // Sibling uniqueness: renaming SIBLING under ROOT to "details" (case-insensitive) is refused.
    let dup = abi_call(json!({
        "op": "validate_update_layer",
        "layers": layers,
        "current_layer_id": ROOT,
        "layer_id": SIBLING,
        "name": "details",
    }));
    assert_eq!(dup["status"], "failed");
    assert_eq!(dup["code"], "duplicate_layer_name");

    // Same name under a DIFFERENT parent is allowed (e.g. renaming OTHER_ROOT to "Details").
    let cross_parent = abi_call(json!({
        "op": "validate_update_layer",
        "layers": layers,
        "current_layer_id": ROOT,
        "layer_id": OTHER_ROOT,
        "name": "Details",
    }));
    assert_eq!(cross_parent["status"], "update_layer_validated");
    assert_eq!(cross_parent["plan"]["name"], "Details");

    // Hiding or locking the current layer is refused.
    let hide_cur = abi_call(json!({
        "op": "validate_update_layer",
        "layers": layers,
        "current_layer_id": ROOT,
        "layer_id": ROOT,
        "visible": false,
    }));
    assert_eq!(hide_cur["status"], "failed");
    assert_eq!(hide_cur["code"], "current_layer_cannot_be_hidden");

    let lock_cur = abi_call(json!({
        "op": "validate_update_layer",
        "layers": layers,
        "current_layer_id": ROOT,
        "layer_id": ROOT,
        "locked": true,
    }));
    assert_eq!(lock_cur["status"], "failed");
    assert_eq!(lock_cur["code"], "current_layer_cannot_be_locked");

    // Making a hidden/locked layer current without unhiding/unlocking is refused.
    let hidden_cur = abi_call(json!({
        "op": "validate_update_layer",
        "layers": layers,
        "current_layer_id": ROOT,
        "layer_id": SIBLING,
        "locked": false,
        "make_current": true,
    }));
    assert_eq!(hidden_cur["status"], "failed");
    assert_eq!(hidden_cur["code"], "current_layer_cannot_be_hidden");

    let locked_cur = abi_call(json!({
        "op": "validate_update_layer",
        "layers": layers,
        "current_layer_id": ROOT,
        "layer_id": SIBLING,
        "visible": true,
        "make_current": true,
    }));
    assert_eq!(locked_cur["status"], "failed");
    assert_eq!(locked_cur["code"], "current_layer_cannot_be_locked");

    // Unknown layer_id is refused cleanly by name.
    let missing = abi_call(json!({
        "op": "validate_update_layer",
        "layers": layers,
        "current_layer_id": ROOT,
        "layer_id": MISSING,
        "name": "Ghost",
    }));
    assert_eq!(missing["status"], "failed");
    assert_eq!(missing["code"], "layer_not_found");

    // Wire schema requires explicit `current_layer_id` key (null or UUID).
    assert!(
        serde_json::from_value::<narwhal_automation::conversation::Input>(json!({
            "op": "validate_update_layer",
            "layers": [],
            "layer_id": ROOT,
            "name": "X"
        }))
        .is_err()
    );
    assert_eq!(
        validate_update_layer(UpdateLayerInput {
            layers: vec![NamedLayerRow {
                id: ROOT.into(),
                name: "Default".into(),
                parent_id: None,
                visible: true,
                locked: false,
            }],
            current_layer_id: Some(ROOT),
            layer_id: ROOT,
            name: Some("Default"),
            color: None,
            visible: None,
            locked: None,
            make_current: None,
        })
        .unwrap()["name"],
        "Default"
    );
}

#[test]
fn update_layer_review_binding_receipt_verification_undo_and_manifest() {
    let mut gate = Gate::default();
    assert_eq!(gate.mode(), Mode::Review);

    // 1. Review mode requires explicit approval; unapproved consume is refused.
    let batch = update_layer_batch(json!({
        "op": "update_layer",
        "layer_id": CHILD,
        "name": "Walls",
        "color": [40, 80, 120],
        "visible": true,
        "locked": false,
        "make_current": true,
    }));
    let staged = gate
        .stage(owner(), "ul_1".into(), batch.clone(), context(0))
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let t = ticket(&staged);
    assert_eq!(
        gate.consume(&t, &context(0)),
        Err("modeling_approval_required")
    );

    // 2. Rejecting in review finishes the ticket with applied=false.
    gate.decide(&t, &context(0), false).unwrap();
    let rejected = gate.result(&t).unwrap();
    assert!(rejected.is_error);
    assert_eq!(rejected.output["applied"], false);
    assert_eq!(rejected.output["code"], "modeling_rejected");

    // 3. Approved + consumed + verified canonical receipt commits and enables follow-up Undo.
    let staged2 = gate
        .stage(owner(), "ul_2".into(), batch.clone(), context(0))
        .unwrap();
    let t2 = ticket(&staged2);
    gate.decide(&t2, &context(0), true).unwrap();
    assert_eq!(
        gate.consume(&t2, &context(0)).unwrap()["status"],
        "modeling_consumed"
    );

    let valid_receipt = json!({
        "applied": true,
        "label": "Update layer",
        "objects": [],
        "layer": {
            "step": "edit_layer",
            "layer_id": CHILD,
            "name": "Walls",
            "parent_id": ROOT,
            "color": [40, 80, 120, 255],
            "visible": true,
            "locked": false,
            "inherited_visible": true,
            "inherited_locked": false,
            "is_current": true,
            "object_count": 2
        },
        "units": "Millimeters",
        "undo": "AI Update layer",
        "undo_serial": 17,
        "assembly": false,
        "visual_quality_evaluated": false
    });

    // Forged receipts (wrong id, wrong name, wrong color, current=false, hidden/locked current, non-empty objects) are refused.
    for (path, bad) in [
        ("/layer/layer_id", json!(ROOT)),
        ("/layer/name", json!("Wrong")),
        ("/layer/color", json!([0, 0, 0, 255])),
        ("/layer/is_current", json!(false)),
        ("/layer/visible", json!(false)),
        ("/layer/locked", json!(true)),
        ("/layer/inherited_visible", json!(false)),
        ("/layer/inherited_locked", json!(true)),
        ("/objects", json!([{"object_id": ROOT}])),
    ] {
        let mut forged = valid_receipt.clone();
        *forged.pointer_mut(path).unwrap() = bad;
        assert_eq!(
            batch.check_output(&forged, 0.001),
            Err("modeling_layer_unverified"),
            "{path}"
        );
    }
    let mut undo_flagged_receipt = valid_receipt.clone();
    undo_flagged_receipt["undo_performed"] = json!(true);
    assert_eq!(
        batch.check_output(&undo_flagged_receipt, 0.001),
        Err("modeling_layer_unverified")
    );
    let mut missing_parent_receipt = valid_receipt.clone();
    missing_parent_receipt["layer"]
        .as_object_mut()
        .unwrap()
        .remove("parent_id");
    assert_eq!(
        batch.check_output(&missing_parent_receipt, 0.001),
        Err("modeling_layer_unverified")
    );

    gate.publication(&t2, valid_receipt, false).unwrap();
    let evidence = gate.evidence();
    assert_eq!(evidence["last_applied"], true);
    assert_eq!(
        evidence["status_text"],
        "CAD evidence: approved layer update was applied."
    );

    // Follow-up explicit Undo binds to the exact undo_serial (17).
    gate.request_intent("undo");
    let undo_batch: Batch = serde_json::from_value(json!({
        "label": "Undo layer update",
        "steps": [{
            "id": "u1",
            "name": "Undo",
            "publish": true,
            "replace": null,
            "action": {"op": "undo"}
        }]
    }))
    .unwrap();
    let staged_undo = gate
        .stage(owner(), "undo_1".into(), undo_batch, context(17))
        .unwrap();
    let tu = ticket(&staged_undo);
    gate.decide(&tu, &context(17), true).unwrap();
    gate.consume(&tu, &context(17)).unwrap();
    gate.publication(
        &tu,
        json!({"applied": true, "objects": [], "undo_performed": true, "label": "Undo AI Update layer"}),
        false,
    )
    .unwrap();

    // Non-rename edit (color only) preserves pre-existing imported names without failing valid_layer_name.
    let color_only_batch: Batch = serde_json::from_value(json!({
        "label": "Recolor imported layer",
        "steps": [{
            "id": "recolor",
            "name": "Recolor",
            "publish": true,
            "replace": null,
            "action": {
                "op": "update_layer",
                "layer_id": CHILD,
                "color": [10, 20, 30]
            }
        }]
    }))
    .unwrap();
    let imported_receipt = json!({
        "applied": true,
        "label": "Recolor imported layer",
        "objects": [],
        "layer": {
            "step": "recolor",
            "layer_id": CHILD,
            "name": "Imported::Legacy ",
            "parent_id": ROOT,
            "color": [10, 20, 30, 255],
            "visible": true,
            "locked": false,
            "inherited_visible": true,
            "inherited_locked": false,
            "is_current": false,
            "object_count": 0
        },
        "units": "Millimeters",
        "undo": "AI Recolor imported layer",
        "undo_serial": 18,
        "assembly": false,
        "visual_quality_evaluated": false
    });
    assert_eq!(
        color_only_batch.check_output(&imported_receipt, 0.001),
        Ok(())
    );
    assert_eq!(gate.evidence()["last_undo"], true);

    // Capability manifest, MCP validator, and scoped authority all register `update_layer`.
    let manifest_meta = capability_manifest::manifest(&ManifestRequest::metadata_only()).unwrap();
    let meta_model = manifest_meta["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    assert_eq!(meta_model["executable"], false);
    assert!(
        meta_model["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "modeling_reader_not_opted_in")
    );
    let manifest_mod =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    let mod_model = manifest_mod["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    let update_variant = mod_model["action_variants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["op"] == "update_layer")
        .unwrap();
    assert_eq!(update_variant["separate_batch_only"], true);
    assert_eq!(update_variant["required"], json!(["layer_id"]));
    assert_eq!(
        update_variant["schema"]["required"],
        json!(["op", "layer_id"])
    );

    // Scoped authority grants fail closed for `update_layer` because ScopeGrantSpec
    // authorizes object UUIDs, not target layer UUIDs.
    assert!(!is_supported_operation("update_layer"));
    let scope_spec = ScopeGrantSpec {
        sources: vec![],
        replacements: vec![],
        operations: vec!["update_layer".into()],
        max_outputs: 1,
        context: context(0),
    };
    assert_eq!(scope_spec.validate(1), Err("invalid_scope_operation"));

    let mcp_args = Map::from_iter([
        ("request_id".into(), json!("req-update-layer-1")),
        ("batch".into(), serde_json::to_value(&batch).unwrap()),
    ]);
    assert_eq!(modeling::validate_mcp("narwhal.model", &mcp_args), Ok(()));

    // Impact report classifies update_layer as LayerUpdate without requiring object inspections.
    let report =
        impact_report::build_report(&t2, &batch, &context(0), Mode::Review, true, vec![]).unwrap();
    assert_eq!(report.proposed_outputs.len(), 1);
    assert_eq!(report.proposed_outputs[0].op, "update_layer");
    assert_eq!(
        report.proposed_outputs[0].impact_kind,
        ImpactKind::LayerUpdate
    );
    assert!(!report.proposed_outputs[0].creates_new_object);
    assert!(!report.proposed_outputs[0].geometry_changed);
    assert!(report.proposed_outputs[0].attributes_changed);
    assert_eq!(
        report.proposed_outputs[0].changed_attribute_fields,
        vec!["name", "color", "visible", "locked", "make_current"]
    );

    // Candidate diff classifies update_layer name vs attribute edits accurately.
    let other_batch = update_layer_batch(json!({
        "op": "update_layer",
        "layer_id": CHILD,
        "name": "Ceilings",
        "color": [10, 20, 30],
        "visible": true,
        "locked": false,
        "make_current": true,
    }));
    let diff = candidate_diff::compare(&batch, &other_batch).unwrap();
    assert!(
        diff["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"].as_str().is_some_and(|p| p.ends_with(".name"))
                && c["category"] == "output_name")
    );
    assert!(diff["changes"].as_array().unwrap().iter().any(|c| {
        c["path"].as_str().is_some_and(|p| p.ends_with(".color")) && c["category"] == "attribute"
    }));
}
