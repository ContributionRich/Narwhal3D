// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for `update_group` and `ungroup` AI modeling actions (Issue #1040):
//! explicit stable `group_id`, bounded add/remove membership edits, named refusals
//! (unknown group, non-member removal, duplicate/already-present add, conflicting
//! add+remove, empty no-op update, invalid UUIDs, already-empty ungroup),
//! last-member removal and ungroup retaining empty group-table rows (matching
//! `RemoveFromGroupCmd` / `UngroupCmd`), Review/Build/MCP gating, capability
//! manifest registration, C ABI validation, and Undo binding.

use narwhal_automation::capability_manifest::{self, HostHooks, ManifestRequest};
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::modeling::{
    self, Batch, Context, GROUP_IDENTITY_SCOPE, Gate, MAX_GROUP_MEMBERS, Mode, Ticket,
};
use narwhal_automation::narwhal_workflow_json;
use narwhal_automation::provider::Provider;
use narwhal_automation::scoped_authority::ScopeGrantSpec;
use serde_json::{Map, Value, json};

const UUID_1: &str = "11111111-aaaa-4111-8111-111111111111";
const UUID_2: &str = "22222222-bbbb-4222-8222-222222222222";
const UUID_3: &str = "33333333-cccc-4333-8333-333333333333";
const LAYER_ID: &str = "44444444-dddd-4444-8444-444444444444";
const GROUP_UUID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const UNKNOWN_GROUP: &str = "ffffffff-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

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

fn binding() -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::Openai,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: false,
        },
        document_context: "doc".into(),
        allow_reads: true,
    }
}

fn update_group_batch(group_id: &str, add: Vec<&str>, remove: Vec<&str>) -> Batch {
    serde_json::from_value(json!({
        "label": "Edit group",
        "steps": [{
            "id": "upd_1",
            "name": "Edit Group",
            "publish": true,
            "replace": null,
            "action": {
                "op": "update_group",
                "group_id": group_id,
                "add": add,
                "remove": remove
            }
        }]
    }))
    .unwrap()
}

fn ungroup_batch(group_id: &str) -> Batch {
    serde_json::from_value(json!({
        "label": "Ungroup",
        "steps": [{
            "id": "ungrp_1",
            "name": "Ungroup",
            "publish": true,
            "replace": null,
            "action": {
                "op": "ungroup",
                "group_id": group_id
            }
        }]
    }))
    .unwrap()
}

fn update_output(
    group_id: &str,
    name: &str,
    added_ids: Vec<&str>,
    removed_ids: Vec<&str>,
    member_ids: Vec<&str>,
    undo_serial: u64,
) -> Value {
    json!({
        "applied": true,
        "label": "Edit group",
        "objects": [],
        "group": {
            "step": "upd_1",
            "group_id": group_id,
            "identity_scope": GROUP_IDENTITY_SCOPE,
            "name": name,
            "added_ids": added_ids,
            "removed_ids": removed_ids,
            "member_ids": member_ids,
            "member_count": member_ids.len(),
            "group_retained": true
        },
        "units": "Millimeters",
        "undo": "AI Edit group",
        "undo_serial": undo_serial,
        "visual_quality_evaluated": false
    })
}

fn ungroup_output(group_id: &str, name: &str, removed_ids: Vec<&str>, undo_serial: u64) -> Value {
    json!({
        "applied": true,
        "label": "Ungroup",
        "objects": [],
        "group": {
            "step": "ungrp_1",
            "group_id": group_id,
            "identity_scope": GROUP_IDENTITY_SCOPE,
            "name": name,
            "removed_ids": removed_ids,
            "member_ids": [],
            "member_count": 0,
            "group_retained": true
        },
        "units": "Millimeters",
        "undo": "AI Ungroup",
        "undo_serial": undo_serial,
        "visual_quality_evaluated": false
    })
}

fn abi_call(payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut out = vec![0u8; 524_288];
    let n =
        unsafe { narwhal_workflow_json(0, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len()) };
    assert!(n > 0, "narwhal_workflow_json failed with {n}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn make_uuid(index: usize) -> String {
    format!("{:08x}-1111-4111-8111-{:012x}", index + 1, index + 1)
}

#[test]
fn update_group_and_ungroup_validate_refusals_bounds_and_separate_batch() {
    let valid_update = update_group_batch(GROUP_UUID, vec![UUID_3], vec![UUID_1]);
    assert_eq!(valid_update.validate(0.001), Ok(()));
    assert_eq!(
        valid_update.targets(),
        vec![UUID_1.to_string(), UUID_3.to_string()]
    );

    let valid_ungroup = ungroup_batch(GROUP_UUID);
    assert_eq!(valid_ungroup.validate(0.001), Ok(()));
    assert!(valid_ungroup.targets().is_empty());

    // Empty no-op update_group refused by name.
    assert_eq!(
        update_group_batch(GROUP_UUID, vec![], vec![]).validate(0.001),
        Err("empty_group_update")
    );

    // Invalid or nil group_id refused by name.
    for bad_gid in [NIL_UUID, "0", "Group0", "", "not-a-uuid"] {
        assert_eq!(
            update_group_batch(bad_gid, vec![UUID_1], vec![]).validate(0.001),
            Err("invalid_group_id")
        );
        assert_eq!(
            ungroup_batch(bad_gid).validate(0.001),
            Err("invalid_group_id")
        );
    }

    // Invalid or nil object UUID in add/remove refused by name.
    for bad_oid in [NIL_UUID, "Box0", "*", ""] {
        assert_eq!(
            update_group_batch(GROUP_UUID, vec![bad_oid], vec![]).validate(0.001),
            Err("invalid_object_id")
        );
        assert_eq!(
            update_group_batch(GROUP_UUID, vec![], vec![bad_oid]).validate(0.001),
            Err("invalid_object_id")
        );
    }

    // Duplicate UUIDs within add or remove (case-insensitive) refused by name.
    let upper_1 = UUID_1.to_ascii_uppercase();
    assert_eq!(
        update_group_batch(GROUP_UUID, vec![UUID_1, upper_1.as_str()], vec![]).validate(0.001),
        Err("duplicate_group_member")
    );
    assert_eq!(
        update_group_batch(GROUP_UUID, vec![], vec![UUID_1, upper_1.as_str()]).validate(0.001),
        Err("duplicate_group_member")
    );

    // Same UUID in both add and remove refused by name.
    assert_eq!(
        update_group_batch(GROUP_UUID, vec![UUID_1], vec![upper_1.as_str()]).validate(0.001),
        Err("conflicting_group_member")
    );

    // Exceeding MAX_GROUP_MEMBERS refused cleanly.
    let over_cap: Vec<String> = (0..=MAX_GROUP_MEMBERS).map(make_uuid).collect();
    let over_cap_refs: Vec<&str> = over_cap.iter().map(String::as_str).collect();
    assert_eq!(
        update_group_batch(GROUP_UUID, over_cap_refs, vec![]).validate(0.001),
        Err("invalid_modeling_step")
    );

    // Separate single-step batch policy enforced for both update_group and ungroup.
    for (shape, expected_err) in [
        (
            json!({"label": "mixed", "steps": [
                {"id": "box1", "name": "Box", "publish": true, "replace": null,
                 "action": {"op": "box", "origin": [0, 0, 0], "size": [1, 1, 1]}},
                {"id": "upd", "name": "Edit", "publish": true, "replace": null,
                 "action": {"op": "update_group", "group_id": GROUP_UUID, "add": [UUID_1], "remove": []}}
            ]}),
            "update_group_must_be_separate_batch",
        ),
        (
            json!({"label": "silent_upd", "steps": [
                {"id": "upd", "name": "Edit", "publish": false, "replace": null,
                 "action": {"op": "update_group", "group_id": GROUP_UUID, "add": [UUID_1], "remove": []}}
            ]}),
            "update_group_must_be_separate_batch",
        ),
        (
            json!({"label": "replace_upd", "steps": [
                {"id": "upd", "name": "Edit", "publish": true, "replace": UUID_1,
                 "action": {"op": "update_group", "group_id": GROUP_UUID, "add": [UUID_1], "remove": []}}
            ]}),
            "update_group_must_be_separate_batch",
        ),
        (
            json!({"label": "mixed_ungroup", "steps": [
                {"id": "box1", "name": "Box", "publish": true, "replace": null,
                 "action": {"op": "box", "origin": [0, 0, 0], "size": [1, 1, 1]}},
                {"id": "u", "name": "Ungroup", "publish": true, "replace": null,
                 "action": {"op": "ungroup", "group_id": GROUP_UUID}}
            ]}),
            "ungroup_must_be_separate_batch",
        ),
        (
            json!({"label": "silent_ungroup", "steps": [
                {"id": "u", "name": "Ungroup", "publish": false, "replace": null,
                 "action": {"op": "ungroup", "group_id": GROUP_UUID}}
            ]}),
            "ungroup_must_be_separate_batch",
        ),
    ] {
        let batch: Batch = serde_json::from_value(shape).unwrap();
        assert_eq!(batch.validate(0.001), Err(expected_err));
    }

    // Unknown fields refused by serde.
    for raw in [
        json!({"label": "cmd", "steps": [{"id": "u", "name": "U", "publish": true, "replace": null,
            "action": {"op": "update_group", "group_id": GROUP_UUID, "add": [UUID_1], "remove": [], "command": "AddToGroup"}}]}),
        json!({"label": "del", "steps": [{"id": "u", "name": "U", "publish": true, "replace": null,
            "action": {"op": "ungroup", "group_id": GROUP_UUID, "delete_group": true}}]}),
    ] {
        assert!(serde_json::from_value::<Batch>(raw).is_err());
    }
}

#[test]
fn c_abi_group_update_and_ungroup_refuse_unknown_non_member_duplicate_and_empty_group() {
    let groups = json!([{"Id": GROUP_UUID, "Name": "Hull Pair", "Index": 0}]);
    let layers = json!([{"id": LAYER_ID, "parent_id": null, "visible": true, "locked": false}]);
    let m1 =
        json!({"requested_id": UUID_1, "object_id": UUID_1, "locked": false, "layer_id": LAYER_ID});
    let m2 =
        json!({"requested_id": UUID_2, "object_id": UUID_2, "locked": false, "layer_id": LAYER_ID});
    let m3 =
        json!({"requested_id": UUID_3, "object_id": UUID_3, "locked": false, "layer_id": LAYER_ID});

    // Unknown group -> group_not_found.
    let unknown_upd = abi_call(json!({
        "op": "validate_update_group",
        "groups": groups,
        "group_id": UNKNOWN_GROUP,
        "current_members": [m1],
        "add_objects": [m2],
        "remove_objects": [],
        "layers": layers
    }));
    assert_eq!(unknown_upd["status"], "failed");
    assert_eq!(unknown_upd["code"], "group_not_found");

    let unknown_ungrp = abi_call(json!({
        "op": "validate_ungroup",
        "groups": groups,
        "group_id": UNKNOWN_GROUP,
        "current_members": [],
        "layers": layers
    }));
    assert_eq!(unknown_ungrp["status"], "failed");
    assert_eq!(unknown_ungrp["code"], "group_not_found");

    // Non-member removal -> not_group_member.
    let non_member = abi_call(json!({
        "op": "validate_update_group",
        "groups": groups,
        "group_id": GROUP_UUID,
        "current_members": [m1],
        "add_objects": [],
        "remove_objects": [m2],
        "layers": layers
    }));
    assert_eq!(non_member["status"], "failed");
    assert_eq!(non_member["code"], "not_group_member");

    // Duplicate add (already a member) -> already_group_member.
    let already = abi_call(json!({
        "op": "validate_update_group",
        "groups": groups,
        "group_id": GROUP_UUID,
        "current_members": [m1],
        "add_objects": [m1],
        "remove_objects": [],
        "layers": layers
    }));
    assert_eq!(already["status"], "failed");
    assert_eq!(already["code"], "already_group_member");

    // Valid update (remove m1, add m3) succeeds and returns expected_member_ids.
    let ok_upd = abi_call(json!({
        "op": "validate_update_group",
        "groups": groups,
        "group_id": GROUP_UUID.to_ascii_uppercase(),
        "current_members": [m1, m2],
        "add_objects": [m3],
        "remove_objects": [m1],
        "layers": layers
    }));
    assert_eq!(ok_upd["status"], "group_update_plan");
    assert_eq!(ok_upd["plan"]["group_id"], GROUP_UUID);
    assert_eq!(
        ok_upd["plan"]["expected_member_ids"],
        json!([UUID_2, UUID_3])
    );

    // Removing the last member leaves expected_member_ids == [] (retains empty row).
    let last_removed = abi_call(json!({
        "op": "validate_update_group",
        "groups": groups,
        "group_id": GROUP_UUID,
        "current_members": [m1],
        "add_objects": [],
        "remove_objects": [m1],
        "layers": layers
    }));
    assert_eq!(last_removed["status"], "group_update_plan");
    assert_eq!(last_removed["plan"]["expected_member_ids"], json!([]));

    // Ungroup empty group -> group_empty.
    let empty_ungrp = abi_call(json!({
        "op": "validate_ungroup",
        "groups": groups,
        "group_id": GROUP_UUID,
        "current_members": [],
        "layers": layers
    }));
    assert_eq!(empty_ungrp["status"], "failed");
    assert_eq!(empty_ungrp["code"], "group_empty");

    // Ungroup non-empty group -> ungroup_plan with all member IDs.
    let ok_ungrp = abi_call(json!({
        "op": "validate_ungroup",
        "groups": groups,
        "group_id": GROUP_UUID,
        "current_members": [m1, m2],
        "layers": layers
    }));
    assert_eq!(ok_ungrp["status"], "ungroup_plan");
    assert_eq!(ok_ungrp["plan"]["remove_ids"], json!([UUID_1, UUID_2]));

    // Verify empty group members passes verify_group_members.
    let verified = abi_call(json!({
        "op": "verify_group_members",
        "expected": [],
        "actual": []
    }));
    assert_eq!(verified["status"], "group_members");
    assert_eq!(verified["plan"]["member_ids"], json!([]));

    // Extra authority field on C ABI request rejected.
    let forged = abi_call(json!({
        "op": "validate_ungroup",
        "groups": groups,
        "group_id": GROUP_UUID,
        "current_members": [m1],
        "layers": layers,
        "approved": true
    }));
    assert_eq!(forged["status"], "failed");
    assert_eq!(forged["code"], "invalid_request");
}

#[test]
fn update_group_and_ungroup_receipts_enforce_identity_and_membership_invariants() {
    let upd_batch = update_group_batch(
        GROUP_UUID.to_ascii_uppercase().as_str(),
        vec![UUID_3.to_ascii_uppercase().as_str()],
        vec![UUID_1],
    );
    let valid_upd = update_output(
        GROUP_UUID,
        "Hull Pair",
        vec![UUID_3],
        vec![UUID_1],
        vec![UUID_2, UUID_3],
        10,
    );
    assert_eq!(upd_batch.check_output(&valid_upd, 0.001), Ok(()));

    // Removing the last member verifies cleanly with member_count=0 and group_retained=true.
    let remove_last = update_group_batch(GROUP_UUID, vec![], vec![UUID_1]);
    let valid_last = update_output(GROUP_UUID, "Hull Pair", vec![], vec![UUID_1], vec![], 11);
    assert_eq!(remove_last.check_output(&valid_last, 0.001), Ok(()));

    for (label, mutator) in [
        (
            "wrong_group_id",
            Box::new(|v: &mut Value| v["group"]["group_id"] = json!(UNKNOWN_GROUP))
                as Box<dyn Fn(&mut Value)>,
        ),
        (
            "uppercase_group_id",
            Box::new(|v: &mut Value| {
                v["group"]["group_id"] = json!(GROUP_UUID.to_ascii_uppercase())
            }),
        ),
        (
            "missing_added_id_in_members",
            Box::new(|v: &mut Value| {
                v["group"]["member_ids"] = json!([UUID_2]);
                v["group"]["member_count"] = json!(1);
            }),
        ),
        (
            "removed_id_still_in_members",
            Box::new(|v: &mut Value| {
                v["group"]["member_ids"] = json!([UUID_1, UUID_2, UUID_3]);
                v["group"]["member_count"] = json!(3);
            }),
        ),
        (
            "group_retained_false",
            Box::new(|v: &mut Value| v["group"]["group_retained"] = json!(false)),
        ),
        (
            "mismatched_member_count",
            Box::new(|v: &mut Value| v["group"]["member_count"] = json!(99)),
        ),
    ] {
        let mut tampered = valid_upd.clone();
        mutator(&mut tampered);
        assert_eq!(
            upd_batch.check_output(&tampered, 0.001),
            Err("modeling_group_unverified"),
            "tamper {label} must fail"
        );
    }

    let ungrp_batch = ungroup_batch(GROUP_UUID);
    let valid_ungrp = ungroup_output(GROUP_UUID, "Hull Pair", vec![UUID_1, UUID_2], 12);
    assert_eq!(ungrp_batch.check_output(&valid_ungrp, 0.001), Ok(()));

    for (label, mutator) in [
        (
            "empty_removed_ids",
            Box::new(|v: &mut Value| v["group"]["removed_ids"] = json!([]))
                as Box<dyn Fn(&mut Value)>,
        ),
        (
            "non_empty_member_ids",
            Box::new(|v: &mut Value| v["group"]["member_ids"] = json!([UUID_1])),
        ),
        (
            "non_zero_member_count",
            Box::new(|v: &mut Value| v["group"]["member_count"] = json!(1)),
        ),
        (
            "group_retained_false",
            Box::new(|v: &mut Value| v["group"]["group_retained"] = json!(false)),
        ),
    ] {
        let mut tampered = valid_ungrp.clone();
        mutator(&mut tampered);
        assert_eq!(
            ungrp_batch.check_output(&tampered, 0.001),
            Err("modeling_group_unverified"),
            "tamper {label} must fail"
        );
    }
}

#[test]
fn review_build_mcp_manifest_and_undo_binding_cover_update_group_and_ungroup() {
    let upd_batch = update_group_batch(GROUP_UUID, vec![UUID_3], vec![UUID_1]);
    let ungrp_batch = ungroup_batch(GROUP_UUID);
    let mut gate = Gate::default();

    // Review gate requires explicit approval before consume for update_group.
    let staged = gate
        .stage(owner(), "upd_call".into(), upd_batch.clone(), context(4))
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let t1 = ticket(&staged);
    assert_eq!(
        gate.consume(&t1, &context(4)).unwrap_err(),
        "modeling_approval_required"
    );
    gate.decide(&t1, &context(4), true).unwrap();
    gate.consume(&t1, &context(4)).unwrap();
    gate.publication(
        &t1,
        update_output(
            GROUP_UUID,
            "Hull Pair",
            vec![UUID_3],
            vec![UUID_1],
            vec![UUID_2, UUID_3],
            5,
        ),
        false,
    )
    .unwrap();
    assert!(
        gate.evidence()["status_text"]
            .as_str()
            .unwrap()
            .contains("approved group updated (2 member(s))")
    );

    // Follow-up ungroup in Build mode still produces an undo_serial for Undo binding.
    gate.set_mode(Mode::Build).unwrap();
    let staged2 = gate
        .stage(
            owner(),
            "ungrp_call".into(),
            ungrp_batch.clone(),
            context(5),
        )
        .unwrap();
    assert_eq!(staged2["status"], "modeling_approved");
    let t2 = ticket(&staged2);
    gate.consume(&t2, &context(5)).unwrap();
    gate.publication(
        &t2,
        ungroup_output(GROUP_UUID, "Hull Pair", vec![UUID_2, UUID_3], 6),
        false,
    )
    .unwrap();
    assert!(
        gate.evidence()["status_text"]
            .as_str()
            .unwrap()
            .contains("approved ungroup detached all members")
    );

    let undo: Batch = serde_json::from_value(json!({
        "label": "undo",
        "steps": [{"id": "u", "name": "Undo", "publish": true, "replace": null, "action": {"op": "undo"}}]
    }))
    .unwrap();
    gate.request_intent("undo");
    assert!(
        gate.stage(owner(), "undo_1".into(), undo, context(6))
            .is_ok()
    );

    // MCP external_modeling enforces Review even after Build mode, and validate_mcp validates both ops.
    let mut conv = Conversation::new(1, binding()).unwrap();
    conv.modeling_mode(Mode::Build).unwrap();
    let ext = conv
        .external_modeling(binding(), "mcp-upd-1".into(), upd_batch.clone(), context(6))
        .unwrap();
    assert_eq!(ext["status"], "modeling_review_required");
    assert_eq!(ext["mode"], "review");

    for (req_id, batch) in [("mcp-upd-2", &upd_batch), ("mcp-ungrp-2", &ungrp_batch)] {
        let valid_mcp = Map::from_iter([
            ("request_id".into(), json!(req_id)),
            ("batch".into(), serde_json::to_value(batch).unwrap()),
        ]);
        assert_eq!(modeling::validate_mcp("narwhal.model", &valid_mcp), Ok(()));
    }

    let empty_mcp = Map::from_iter([
        ("request_id".into(), json!("mcp-upd-empty")),
        (
            "batch".into(),
            serde_json::to_value(update_group_batch(GROUP_UUID, vec![], vec![])).unwrap(),
        ),
    ]);
    assert_eq!(
        modeling::validate_mcp("narwhal.model", &empty_mcp),
        Err("empty_group_update")
    );

    // Capability manifest exposes both ops with truthful blockers and separate_batch_only=true.
    let meta = capability_manifest::manifest(&ManifestRequest::metadata_only()).unwrap();
    let meta_model = meta["entries"]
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

    let mut no_review = HostHooks::present();
    no_review.modeling_review = false;
    let blocked =
        capability_manifest::manifest(&ManifestRequest::modeling_review(no_review)).unwrap();
    let blocked_model = blocked["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    assert_eq!(blocked_model["executable"], false);
    assert!(
        blocked_model["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "host_modeling_review_hook_unavailable")
    );

    let ready =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    let ready_model = ready["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    assert_eq!(ready_model["executable"], true);
    let variants = ready_model["action_variants"].as_array().unwrap();
    for op in ["update_group", "ungroup"] {
        let entry = variants.iter().find(|v| v["op"] == op).unwrap();
        assert_eq!(entry["separate_batch_only"], true);
    }
}

#[test]
fn scoped_authority_excludes_update_group_and_ungroup_and_caps_chat_budget() {
    // Scoped Build grants only cover object UUIDs, so existing-group edits are refused.
    for op in ["update_group", "ungroup"] {
        let spec = ScopeGrantSpec {
            sources: vec![UUID_1.into()],
            replacements: vec![],
            operations: vec![op.into()],
            max_outputs: 1,
            context: context(0),
        };
        assert_eq!(spec.validate(1), Err("invalid_scope_operation"));
    }

    let mut gate = Gate::default();
    gate.set_mode(Mode::Build).unwrap();
    gate.set_scope(ScopeGrantSpec {
        sources: vec![UUID_1.into()],
        replacements: vec![],
        operations: vec!["box".into()],
        max_outputs: 1,
        context: context(0),
    })
    .unwrap();
    assert_eq!(
        gate.stage(
            owner(),
            "scoped_upd".into(),
            update_group_batch(GROUP_UUID, vec![UUID_1], vec![]),
            context(0),
        ),
        Err("modeling_scope_operation_denied")
    );
    assert_eq!(
        gate.stage(
            owner(),
            "scoped_ungrp".into(),
            ungroup_batch(GROUP_UUID),
            context(0),
        ),
        Err("modeling_scope_operation_denied")
    );

    // Oversized existing group (> MAX_GROUP_MEMBERS) is refused before any mutation
    // so receipts stay within Conversation::results's 16,384-byte tool_result_budget.
    let groups = json!([{"Id": GROUP_UUID, "Name": "Oversized", "Index": 0}]);
    let layers = json!([{"id": LAYER_ID, "parent_id": null, "visible": true, "locked": false}]);
    let oversized_members: Vec<Value> = (0..=MAX_GROUP_MEMBERS)
        .map(|i| {
            let id = make_uuid(i);
            json!({"requested_id": id, "object_id": id, "locked": false, "layer_id": LAYER_ID})
        })
        .collect();
    let res = abi_call(json!({
        "op": "validate_ungroup",
        "groups": groups,
        "group_id": GROUP_UUID,
        "current_members": oversized_members,
        "layers": layers
    }));
    assert_eq!(res["status"], "failed");
    assert_eq!(res["code"], "group_member_limit");
}
