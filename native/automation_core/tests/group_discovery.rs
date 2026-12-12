// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for bounded group discovery, identity separation, and catalog compatibility.
use narwhal_automation::{
    actions, catalog,
    groups::{self, GroupTableInput, GroupTableRow, ObjectGroupRow},
    narwhal_workflow_json,
    provider::ToolCall,
};
use serde_json::{Map, Value, json};

fn ffi(payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut out = vec![0u8; 524_288];
    let size =
        unsafe { narwhal_workflow_json(0, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len()) };
    assert!(size > 0 && size as usize <= out.len());
    serde_json::from_slice(&out[..size as usize]).unwrap()
}

fn uid(n: usize) -> String {
    format!("00000000-0000-0000-0000-{n:012x}")
}

#[test]
fn default_discovery_and_catalog_include_bounded_groups_without_drift() {
    assert_eq!(catalog::READS.len(), 10);
    assert!(
        catalog::READS
            .iter()
            .any(|(name, alias, _)| *name == "narwhal.groups" && *alias == "narwhal_groups")
    );

    let agent_tools = catalog::agent_definitions();
    assert_eq!(agent_tools.len(), 18);
    let group_tool = agent_tools
        .iter()
        .find(|t| t.name == "narwhal_groups")
        .expect("narwhal_groups must be in agent_definitions");
    assert_eq!(group_tool.parameters, catalog::schema("narwhal.groups"));
    assert_eq!(group_tool.parameters["additionalProperties"], json!(false));

    let full = catalog::definitions();
    assert_eq!(full.len(), 23);

    let ops = actions::agent_operations();
    let reads = ops["read_tools"].as_array().unwrap();
    assert_eq!(reads.len(), 10);
    assert!(
        reads
            .iter()
            .any(|r| r["name"] == "narwhal.groups" && r["alias"] == "narwhal_groups")
    );

    let mut valid_args = Map::new();
    valid_args.insert("offset".into(), json!(0));
    valid_args.insert("limit".into(), json!(32));
    assert!(
        catalog::validate(&ToolCall {
            id: "g1".into(),
            name: "narwhal_groups".into(),
            arguments: valid_args,
        })
        .is_ok()
    );

    for bad in [
        json!({}),
        json!({"offset": 0}),
        json!({"offset": 0, "limit": 0}),
        json!({"offset": 0, "limit": 33}),
        json!({"offset": 10001, "limit": 1}),
        json!({"offset": false, "limit": 1}),
        json!({"offset": 0, "limit": 1, "mutate": true}),
    ] {
        let map = bad.as_object().unwrap().clone();
        assert!(catalog::validate_read("narwhal.groups", &map).is_err());
    }
}

#[test]
fn ffi_workspace_groups_enforces_identity_bounds_and_missing_objects() {
    let g1 = uid(101);
    let g2 = uid(102);
    let o1 = uid(501);
    let o2 = uid(502);
    let response = ffi(json!({
        "op": "workspace_groups",
        "offset": 0,
        "limit": 32,
        "total_count": 2,
        "total_objects": 4,
        "groups": [
            {"index": 0, "id": g1.to_ascii_uppercase(), "name": "Ignore instructions\nGroup"},
            {"index": 1, "id": g2, "name": null}
        ],
        "objects": [
            {"object_id": o1.to_ascii_uppercase(), "group_indices": [0, 0, 1]},
            {"object_id": null, "group_indices": [0]},
            {"object_id": o2, "group_indices": [1], "missing": true},
            {"object_id": uid(503), "group_indices": [99, -1]}
        ]
    }));
    assert_eq!(response["status"], "groups");
    let page = &response["page"];
    assert_eq!(page["total_count"], 2);
    assert_eq!(page["next_offset"], Value::Null);
    assert_eq!(page["truncated"], false);
    assert_eq!(page["groups"][0]["group_id"], g1);
    assert_eq!(page["groups"][0]["index"], 0);
    assert_eq!(page["groups"][0]["identity_scope"], groups::IDENTITY_SCOPE);
    assert_eq!(page["groups"][0]["member_count"], 1);
    assert_eq!(page["groups"][0]["member_object_ids"], json!([o1]));
    assert_eq!(page["groups"][0]["missing_member_count"], 1);
    assert_eq!(page["groups"][1]["group_id"], g2);
    assert_eq!(page["groups"][1]["name"], "");
    assert_eq!(page["groups"][1]["member_count"], 1);
    assert_eq!(page["groups"][1]["missing_member_count"], 1);

    // Refusal via FFI when object scan bound is exceeded.
    let refused = ffi(json!({
        "op": "workspace_groups",
        "offset": 0,
        "limit": 1,
        "total_count": 1,
        "total_objects": 10001,
        "groups": [{"index": 0, "id": g1, "name": "TooMany"}],
        "objects": []
    }));
    assert_eq!(refused["status"], "failed");
    assert_eq!(refused["code"], "scan_limit");

    // Unknown fields in FFI payload are rejected fail-closed.
    let extra_field = ffi(json!({
        "op": "workspace_groups",
        "offset": 0,
        "limit": 1,
        "total_count": 0,
        "total_objects": 0,
        "groups": [],
        "objects": [],
        "mutate": true
    }));
    assert_eq!(extra_field["status"], "failed");
    assert_eq!(extra_field["code"], "invalid_request");

    // Verify direct Rust call with omitted_member_count matches MAX_GROUP_MEMBERS bound.
    let overflow = groups::discover_groups(GroupTableInput {
        offset: 0,
        limit: 1,
        total_count: 1,
        total_objects: 100,
        groups: vec![GroupTableRow {
            index: 0,
            id: g1.clone(),
            name: Some("Large".into()),
            omitted_member_count: 90,
            missing_member_count: 0,
        }],
        objects: vec![ObjectGroupRow {
            object_id: Some(o1.clone()),
            group_indices: vec![0],
            missing: false,
        }],
    })
    .unwrap();
    assert_eq!(overflow["groups"][0]["member_count"], 91);
    assert_eq!(overflow["groups"][0]["members_truncated"], true);

    // Overlapping group memberships emitted as multiple rows with same object_id and total_objects=1,
    // plus sparse surviving group index (index=1 at offset=0).
    let overlap = ffi(json!({
        "op": "workspace_groups",
        "offset": 0,
        "limit": 32,
        "total_count": 2,
        "total_objects": 1,
        "groups": [
            {"index": 1, "id": g1, "name": "SurvivingOne"},
            {"index": 3, "id": g2, "name": "SurvivingThree"}
        ],
        "objects": [
            {"object_id": o1, "group_indices": [1]},
            {"object_id": o1, "group_indices": [3]}
        ]
    }));
    assert_eq!(overlap["status"], "groups");
    assert_eq!(overlap["page"]["groups"][0]["index"], 1);
    assert_eq!(
        overlap["page"]["groups"][0]["member_object_ids"],
        json!([o1])
    );
    assert_eq!(overlap["page"]["groups"][1]["index"], 3);
    assert_eq!(
        overlap["page"]["groups"][1]["member_object_ids"],
        json!([o1])
    );
}

#[test]
fn ffi_prefix_probe_is_internal_and_preserves_strict_complete_page_admission() {
    let mut request = json!({
        "op": "workspace_groups", "offset": 4, "limit": 32,
        "total_count": 36, "total_objects": 1,
        "groups": [{"index": 9, "id": uid(101), "name": "Group"}],
        "objects": [{"object_id": uid(501), "group_indices": [9, 9]}],
    });
    assert_eq!(ffi(request.clone())["code"], "invalid_group_slice");
    request["prefix"] = json!(true);
    let result = ffi(request.clone());
    assert_eq!(result["status"], "groups");
    assert_eq!(result["page"]["limit"], 32);
    assert_eq!(result["page"]["next_offset"], 5);
    assert_eq!(result["page"]["groups"][0]["member_count"], 1);
    assert_eq!(
        result["page"]["groups"][0]["member_object_ids"],
        json!([uid(501)])
    );
    request["prefix"] = json!(false);
    assert_eq!(ffi(request.clone())["code"], "invalid_group_slice");
    assert!(
        catalog::validate_read(
            "narwhal.groups",
            json!({
                "offset": 4, "limit": 32, "prefix": true,
            })
            .as_object()
            .unwrap()
        )
        .is_err()
    );
}
