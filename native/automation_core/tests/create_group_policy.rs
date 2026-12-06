//! Integration tests for the `create_group` AI modeling action (Issue #191 / A6):
//! explicit existing non-nil object UUIDs only, bounded membership (`1..=64`),
//! case-insensitive duplicate UUID refusal, separate single-step batch policy,
//! stable canonical lowercase UUID `group_id` receipt (`identity_scope`),
//! Review/Build/MCP gating, evidence reporting, and follow-up Undo binding.
//! Public crate API only; no mocks, host, or geometry.

use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::modeling::{
    self, Batch, Context, GROUP_IDENTITY_SCOPE, Gate, MAX_GROUP_MEMBERS, Mode, Ticket,
};
use narwhal_automation::provider::Provider;
use serde_json::{Map, Value, json};

const UUID_1: &str = "11111111-aaaa-4111-8111-111111111111";
const UUID_2: &str = "22222222-bbbb-4222-8222-222222222222";
const GROUP_UUID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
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

fn create_group_batch(object_ids: Vec<&str>, name: Option<&str>) -> Batch {
    serde_json::from_value(json!({
        "label": "Group assembly",
        "steps": [{
            "id": "grp_1",
            "name": "Group Assembly",
            "publish": true,
            "replace": null,
            "action": {
                "op": "create_group",
                "object_ids": object_ids,
                "name": name
            }
        }]
    }))
    .unwrap()
}

fn group_output(group_id: &str, name: &str, member_ids: Vec<&str>, undo_serial: u64) -> Value {
    json!({
        "applied": true,
        "label": "Group assembly",
        "objects": [],
        "group": {
            "step": "grp_1",
            "group_id": group_id,
            "identity_scope": GROUP_IDENTITY_SCOPE,
            "name": name,
            "member_ids": member_ids,
            "member_count": member_ids.len()
        },
        "units": "Millimeters",
        "undo": "AI Group assembly",
        "undo_serial": undo_serial,
        "visual_quality_evaluated": false
    })
}

fn make_uuid(index: usize) -> String {
    format!("{:08x}-1111-4111-8111-{:012x}", index + 1, index + 1)
}

#[test]
fn create_group_validates_bounds_explicit_uuids_duplicates_and_separate_batch() {
    // Valid with explicit name and with null name (auto Group<N>).
    let named = create_group_batch(vec![UUID_1, UUID_2], Some("Hull Parts"));
    assert_eq!(named.validate(0.001), Ok(()));
    assert_eq!(
        named.targets(),
        vec![UUID_1.to_string(), UUID_2.to_string()]
    );

    let auto_named = create_group_batch(vec![UUID_1], None);
    assert_eq!(auto_named.validate(0.001), Ok(()));

    // Exact upper bound (64 distinct non-nil UUIDs) succeeds; 65 is refused.
    let at_cap: Vec<String> = (0..MAX_GROUP_MEMBERS).map(make_uuid).collect();
    let at_cap_refs: Vec<&str> = at_cap.iter().map(String::as_str).collect();
    assert_eq!(
        create_group_batch(at_cap_refs, None).validate(0.001),
        Ok(())
    );

    let over_cap: Vec<String> = (0..=MAX_GROUP_MEMBERS).map(make_uuid).collect();
    let over_cap_refs: Vec<&str> = over_cap.iter().map(String::as_str).collect();
    assert_eq!(
        create_group_batch(over_cap_refs, None).validate(0.001),
        Err("invalid_modeling_step")
    );

    // Empty member list refused.
    assert_eq!(
        create_group_batch(vec![], None).validate(0.001),
        Err("invalid_modeling_step")
    );

    // Nil UUID, names, wildcards, and arbitrary text refused.
    for bad_id in [NIL_UUID, "Box0", "selected", "*", "", "step_1", "Group0"] {
        assert_eq!(
            create_group_batch(vec![bad_id], None).validate(0.001),
            Err("invalid_modeling_step"),
            "must reject non-UUID or nil target: {bad_id}"
        );
    }

    // Exact and case-insensitive duplicate UUIDs refused.
    assert_eq!(
        create_group_batch(vec![UUID_1, UUID_1], None).validate(0.001),
        Err("duplicate_group_member")
    );
    let upper = UUID_1.to_ascii_uppercase();
    assert_eq!(
        create_group_batch(vec![UUID_1, upper.as_str()], None).validate(0.001),
        Err("duplicate_group_member")
    );

    // Invalid group names refused (blank, leading/trailing whitespace, control chars, >96 bytes).
    let long_name = "g".repeat(97);
    for bad_name in [
        "",
        "   ",
        " Hull Pair",
        "Hull Pair ",
        "bad\nname",
        "bad\tname",
        long_name.as_str(),
    ] {
        assert_eq!(
            create_group_batch(vec![UUID_1], Some(bad_name)).validate(0.001),
            Err("invalid_modeling_step"),
            "must reject invalid group name"
        );
    }

    // Separate single-step batch policy: mixed, unpublished, or replace != null rejected.
    for shape in [
        json!({"label": "mixed", "steps": [
            {"id": "box1", "name": "Box", "publish": true, "replace": null,
             "action": {"op": "box", "origin": [0, 0, 0], "size": [1, 1, 1]}},
            {"id": "grp_1", "name": "Group", "publish": true, "replace": null,
             "action": {"op": "create_group", "object_ids": [UUID_1], "name": null}}
        ]}),
        json!({"label": "silent", "steps": [
            {"id": "grp_1", "name": "Group", "publish": false, "replace": null,
             "action": {"op": "create_group", "object_ids": [UUID_1], "name": null}}
        ]}),
        json!({"label": "replace", "steps": [
            {"id": "grp_1", "name": "Group", "publish": true, "replace": UUID_1,
             "action": {"op": "create_group", "object_ids": [UUID_1], "name": null}}
        ]}),
    ] {
        let b: Batch = serde_json::from_value(shape).unwrap();
        assert_eq!(
            b.validate(0.001),
            Err("create_group_must_be_separate_batch")
        );
    }

    // Unknown fields (arbitrary command text / implicit selection) rejected by serde.
    for raw in [
        json!({"label": "cmd", "steps": [{"id": "g", "name": "G", "publish": true, "replace": null,
            "action": {"op": "create_group", "object_ids": [UUID_1], "name": null, "command": "Group"}}]}),
        json!({"label": "sel", "steps": [{"id": "g", "name": "G", "publish": true, "replace": null,
            "action": {"op": "create_group", "object_ids": [UUID_1], "name": null, "use_selection": true}}]}),
    ] {
        assert!(serde_json::from_value::<Batch>(raw).is_err());
    }
}

#[test]
fn create_group_receipt_enforces_stable_uuid_identity_and_exact_membership() {
    // Mixed-case input UUID normalizes to canonical lowercase in the verified receipt.
    let upper_1 = UUID_1.to_ascii_uppercase();
    let batch = create_group_batch(vec![upper_1.as_str(), UUID_2], Some("Assembly"));

    let valid = group_output(GROUP_UUID, "Assembly", vec![UUID_1, UUID_2], 9);
    assert_eq!(batch.check_output(&valid, 0.001), Ok(()));

    // Non-empty objects array or applied != true rejected as receipt invalid.
    let mut bad_objects = valid.clone();
    bad_objects["objects"] = json!([{"object_id": UUID_1}]);
    assert_eq!(
        batch.check_output(&bad_objects, 0.001),
        Err("modeling_receipt_invalid")
    );

    let mut not_applied = valid.clone();
    not_applied["applied"] = json!(false);
    assert_eq!(
        batch.check_output(&not_applied, 0.001),
        Err("modeling_receipt_invalid")
    );

    // Every group identity/membership tamper must be rejected with modeling_group_unverified.
    let upper_group = GROUP_UUID.to_ascii_uppercase();
    for (label, mutator) in [
        (
            "nil_group_id",
            Box::new(|v: &mut Value| v["group"]["group_id"] = json!(NIL_UUID))
                as Box<dyn Fn(&mut Value)>,
        ),
        (
            "uppercase_group_id",
            Box::new(move |v: &mut Value| v["group"]["group_id"] = json!(upper_group)),
        ),
        (
            "index_as_group_id",
            Box::new(|v: &mut Value| v["group"]["group_id"] = json!("0")),
        ),
        (
            "wrong_identity_scope",
            Box::new(|v: &mut Value| v["group"]["identity_scope"] = json!("name")),
        ),
        (
            "wrong_name",
            Box::new(|v: &mut Value| v["group"]["name"] = json!("Other")),
        ),
        (
            "dropped_member",
            Box::new(|v: &mut Value| {
                v["group"]["member_ids"] = json!([UUID_1]);
                v["group"]["member_count"] = json!(1);
            }),
        ),
        (
            "mismatched_member_count",
            Box::new(|v: &mut Value| v["group"]["member_count"] = json!(1)),
        ),
        (
            "uppercase_member_id",
            Box::new(|v: &mut Value| {
                v["group"]["member_ids"] = json!([UUID_1.to_ascii_uppercase(), UUID_2]);
            }),
        ),
        (
            "wrong_step_id",
            Box::new(|v: &mut Value| v["group"]["step"] = json!("other_step")),
        ),
    ] {
        let mut tampered = valid.clone();
        mutator(&mut tampered);
        assert_eq!(
            batch.check_output(&tampered, 0.001),
            Err("modeling_group_unverified"),
            "tamper case {label} must fail verification"
        );
    }
}

#[test]
fn create_group_gate_review_evidence_undo_binding_and_mcp_validation() {
    let batch = create_group_batch(vec![UUID_1, UUID_2], None);
    let mut gate = Gate::default();

    // Default Review mode requires explicit approval before consume.
    let staged = gate
        .stage(owner(), "grp_call".into(), batch.clone(), context(4))
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let t = ticket(&staged);
    assert_eq!(
        gate.consume(&t, &context(4)).unwrap_err(),
        "modeling_approval_required"
    );
    gate.decide(&t, &context(4), true).unwrap();
    gate.consume(&t, &context(4)).unwrap();

    // Publication accepts verified group receipt (with auto-assigned Group0 name).
    let receipt = group_output(GROUP_UUID, "Group0", vec![UUID_1, UUID_2], 5);
    gate.publication(&t, receipt.clone(), false).unwrap();

    let evidence = gate.evidence();
    assert_eq!(evidence["applied_batches"], 1);
    assert_eq!(evidence["last_applied"], true);
    assert!(
        evidence["status_text"]
            .as_str()
            .unwrap()
            .contains("approved group created with 2 member(s)")
    );

    // Follow-up AI Undo binds cleanly to undo_serial = 5 from the group receipt.
    let undo: Batch = serde_json::from_value(json!({
        "label": "undo",
        "steps": [{"id": "u", "name": "Undo", "publish": true, "replace": null, "action": {"op": "undo"}}]
    }))
    .unwrap();
    gate.request_intent("undo");
    assert!(
        gate.stage(owner(), "undo_1".into(), undo, context(5))
            .is_ok()
    );

    // MCP external_modeling enforces Review even after Build mode, and validate_mcp accepts valid batch.
    let mut conv = Conversation::new(1, binding()).unwrap();
    conv.modeling_mode(Mode::Build).unwrap();
    let ext = conv
        .external_modeling(binding(), "mcp-grp-1".into(), batch.clone(), context(5))
        .unwrap();
    assert_eq!(ext["status"], "modeling_review_required");
    assert_eq!(ext["mode"], "review");

    let valid_mcp = Map::from_iter([
        ("request_id".into(), json!("mcp-grp-2")),
        ("batch".into(), serde_json::to_value(&batch).unwrap()),
    ]);
    assert_eq!(modeling::validate_mcp("narwhal.model", &valid_mcp), Ok(()));

    let bad_batch = create_group_batch(vec![UUID_1, UUID_1], None);
    let dup_mcp = Map::from_iter([
        ("request_id".into(), json!("mcp-grp-3")),
        ("batch".into(), serde_json::to_value(&bad_batch).unwrap()),
    ]);
    assert_eq!(
        modeling::validate_mcp("narwhal.model", &dup_mcp),
        Err("duplicate_group_member")
    );
}
