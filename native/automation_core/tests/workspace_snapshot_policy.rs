// SPDX-License-Identifier: GPL-3.0-or-later
//! Schema validation, refusal codes, and C ABI (`narwhal_workflow_json`)
//! integration tests for workspace snapshots (#1045).

use narwhal_automation::narwhal_workflow_json;
use narwhal_automation::workspace::{
    MAX_COMMAND_PHASE_CHARS, MAX_VIEW_NAME_CHARS, validate_workspace_snapshot,
};
use serde_json::{Value, json};

fn abi_raw(raw: &[u8]) -> Value {
    let mut out = vec![0u8; 524_288];
    let n =
        unsafe { narwhal_workflow_json(0, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len()) };
    assert!(n > 0, "narwhal_workflow_json failed with {n}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn abi_call(payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    abi_raw(&raw)
}

fn sample_snapshot() -> Value {
    json!({
        "cplane": {
            "origin": [12.0, -3.5, 1e100],
            "xaxis": [2.0, 3.0, 4.0],
            "yaxis": [-7.0, 0.0, 1.0],
            "zaxis": [0.0, 0.0, 0.0]
        },
        "view": {
            "name": "\u{1f300}".repeat(MAX_VIEW_NAME_CHARS),
            "projection": "PERSP"
        },
        "command_phase": "\u{1f300}".repeat(MAX_COMMAND_PHASE_CHARS)
    })
}

#[test]
fn ffi_validates_null_and_populated_workspace_snapshots() {
    let null_res = abi_call(json!({
        "op": "validate_workspace_snapshot",
        "snapshot": null
    }));
    assert_eq!(null_res["status"], "workspace_snapshot_validated");
    assert!(null_res["snapshot"].is_null());

    let snap = sample_snapshot();
    for projection in ["PERSP", "ORTHO", "CAMERA"] {
        let mut candidate = snap.clone();
        candidate["view"]["projection"] = json!(projection);
        let res = abi_call(json!({
            "op": "validate_workspace_snapshot",
            "snapshot": candidate
        }));
        assert_eq!(res["status"], "workspace_snapshot_validated");
        assert_eq!(res["snapshot"]["view"]["projection"], projection);
        assert_eq!(res["snapshot"]["cplane"], snap["cplane"]);
        assert_eq!(res["snapshot"]["command_phase"], snap["command_phase"]);
    }
}

#[test]
fn ffi_rejects_missing_extra_duplicate_and_malformed_snapshot_fields() {
    // Missing `snapshot` field on request fails request decoding.
    let missing_arg = abi_call(json!({"op": "validate_workspace_snapshot"}));
    assert_eq!(missing_arg["status"], "failed");
    assert_eq!(missing_arg["code"], "invalid_request");

    // Duplicate object keys inside snapshot are rejected by strict_json.
    let dup = br#"{"op":"validate_workspace_snapshot","snapshot":{"cplane":null,"cplane":null,"view":null,"command_phase":null}}"#;
    let dup_res = abi_raw(dup);
    assert_eq!(dup_res["status"], "failed");
    assert_eq!(dup_res["code"], "invalid_json");

    // Huge out-of-f64-range number is rejected.
    let overflow = br#"{"op":"validate_workspace_snapshot","snapshot":{"cplane":{"origin":[1e1000,0,0],"xaxis":[1,0,0],"yaxis":[0,1,0],"zaxis":[0,0,1]},"view":null,"command_phase":null}}"#;
    let overflow_res = abi_raw(overflow);
    assert_eq!(overflow_res["status"], "failed");

    let snap = sample_snapshot();
    let cases = [
        (json!([]), "invalid_workspace_snapshot"),
        (json!({}), "invalid_workspace_snapshot"),
        (
            json!({
                "cplane": null,
                "view": null,
                "command_phase": null,
                "extra": 1
            }),
            "invalid_workspace_snapshot",
        ),
        (
            json!({
                "cplane": {"origin": [true, 0, 0], "xaxis": [1, 0, 0], "yaxis": [0, 1, 0], "zaxis": [0, 0, 1]},
                "view": null,
                "command_phase": null
            }),
            "invalid_workspace_coordinate",
        ),
        (
            json!({
                "cplane": {"origin": [0, 0], "xaxis": [1, 0, 0], "yaxis": [0, 1, 0], "zaxis": [0, 0, 1]},
                "view": null,
                "command_phase": null
            }),
            "invalid_workspace_cplane_vector",
        ),
        (
            json!({
                "cplane": null,
                "view": {"name": "v".repeat(257), "projection": "PERSP"},
                "command_phase": null
            }),
            "workspace_view_name_too_long",
        ),
        (
            json!({
                "cplane": null,
                "view": {"name": "Top", "projection": "persp"},
                "command_phase": null
            }),
            "invalid_workspace_view_projection",
        ),
        (
            json!({
                "cplane": null,
                "view": null,
                "command_phase": "p".repeat(65)
            }),
            "workspace_command_phase_too_long",
        ),
    ];
    for (bad, expected_code) in cases {
        assert_eq!(validate_workspace_snapshot(&bad), Err(expected_code));
        let res = abi_call(json!({
            "op": "validate_workspace_snapshot",
            "snapshot": bad
        }));
        assert_eq!(res["status"], "failed");
        assert_eq!(res["code"], expected_code);
    }
    assert!(validate_workspace_snapshot(&snap).is_ok());
}
