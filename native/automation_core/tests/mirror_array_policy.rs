//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for `mirror` and `array` (`linear` | `polar`) in
//! `narwhal_model`: schema, capability manifest blockers, named refusal codes,
//! reflection orientation-fix solidity & outward-normal verification, N-copy
//! centroid checks, Review/Build gating, ScopedAuthority, ConstraintEnvelope,
//! single Undo serial tracking, and C ABI dispatch.

use narwhal_automation::capability_manifest::{self, HostHooks, ManifestRequest};
use narwhal_automation::conversation::Token;
use narwhal_automation::mirror_array::{
    ArrayKind, OrientedSolid, array_transforms, expected_array_centroids, expected_mirror_centroid,
    mirror_matrix, mirror_oriented_solid,
};
use narwhal_automation::modeling::{self, Action, Batch, Context, Gate, Mode, Step, Ticket};
use narwhal_automation::modeling_constraints::{
    ConstraintCheck, ConstraintEnvelope, StepConstraint,
};
use narwhal_automation::narwhal_workflow_json;
use narwhal_automation::scoped_authority::ScopeGrantSpec;
use serde_json::{Map, Value, json};

const UUID_SRC: &str = "11111111-1111-4111-8111-111111111111";

fn context(undo_top_serial: u64) -> Context {
    Context {
        document_session: "doc-1041".into(),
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

fn abi_call(payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let mut out = vec![0u8; 524_288];
    let n =
        unsafe { narwhal_workflow_json(0, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len()) };
    assert!(n > 0, "narwhal_workflow_json failed: {n}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn parse_batch(v: Value) -> Batch {
    serde_json::from_value(v).unwrap()
}

#[test]
fn capability_manifest_registers_mirror_and_array_with_truthful_blockers() {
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
            .contains(&json!("modeling_reader_not_opted_in"))
    );

    let mut no_review_hooks = HostHooks::present();
    no_review_hooks.modeling_review = false;
    let unhooked =
        capability_manifest::manifest(&ManifestRequest::modeling_review(no_review_hooks)).unwrap();
    let unhooked_model = unhooked["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    assert_eq!(unhooked_model["executable"], false);
    assert!(
        unhooked_model["blockers"]
            .as_array()
            .unwrap()
            .contains(&json!("host_modeling_review_hook_unavailable"))
    );

    let ready =
        capability_manifest::manifest(&ManifestRequest::modeling_review(HostHooks::present()))
            .unwrap();
    assert_eq!(
        ready["resource_limits"]["array_count"],
        json!({"minimum": 2, "maximum": 64})
    );
    let model = ready["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "narwhal_model")
        .unwrap();
    let variants = model["action_variants"].as_array().unwrap();
    let mirror = variants.iter().find(|v| v["op"] == "mirror").unwrap();
    assert_eq!(mirror["fields"], json!(["normal", "origin", "source"]));
    assert_eq!(mirror["separate_batch_only"], false);
    let array = variants.iter().find(|v| v["op"] == "array").unwrap();
    assert_eq!(
        array["fields"],
        json!([
            "angle_degrees",
            "axis_direction",
            "axis_origin",
            "count",
            "kind",
            "offset",
            "source"
        ])
    );
    assert_eq!(array["separate_batch_only"], false);
}

#[test]
fn validation_refuses_all_degenerate_and_conflicting_mirror_array_cases_by_name() {
    // Mirror invalid normal / origin
    let bad_mirror_normal = parse_batch(json!({
        "label": "bad-mirror",
        "steps": [{
            "id": "m", "name": "Mirror", "publish": true, "replace": null,
            "action": {"op": "mirror", "source": UUID_SRC, "origin": [0, 0, 0], "normal": [0, 0, 0]}
        }]
    }));
    assert_eq!(
        bad_mirror_normal.validate(0.001),
        Err("invalid_mirror_plane_normal")
    );

    let nan_mirror = Batch {
        label: "nan-mirror".into(),
        steps: vec![Step {
            id: "m".into(),
            name: "Mirror".into(),
            publish: true,
            replace: None,
            action: Action::Mirror {
                source: UUID_SRC.into(),
                origin: [0.0, 0.0, 0.0],
                normal: [f64::NAN, 0.0, 1.0],
            },
        }],
    };
    assert_eq!(
        nan_mirror.validate(0.001),
        Err("invalid_mirror_plane_normal")
    );

    // Array count outside 2..=64
    for bad_count in [0, 1, 65] {
        let b = parse_batch(json!({
            "label": "bad-count",
            "steps": [{
                "id": "a", "name": "Array", "publish": true, "replace": null,
                "action": {"op": "array", "source": UUID_SRC, "kind": "linear", "count": bad_count, "offset": [10, 0, 0]}
            }]
        }));
        assert_eq!(b.validate(0.001), Err("invalid_array_count"));
    }

    // Zero linear offset
    let zero_offset = parse_batch(json!({
        "label": "zero-offset",
        "steps": [{
            "id": "a", "name": "Array", "publish": true, "replace": null,
            "action": {"op": "array", "source": UUID_SRC, "kind": "linear", "count": 3, "offset": [0, 0, 0]}
        }]
    }));
    assert_eq!(
        zero_offset.validate(0.001),
        Err("invalid_linear_array_offset")
    );

    // Missing linear offset
    let missing_offset = parse_batch(json!({
        "label": "missing-offset",
        "steps": [{
            "id": "a", "name": "Array", "publish": true, "replace": null,
            "action": {"op": "array", "source": UUID_SRC, "kind": "linear", "count": 3}
        }]
    }));
    assert_eq!(
        missing_offset.validate(0.001),
        Err("missing_linear_array_offset")
    );

    // Conflicting fields for linear vs polar
    let linear_with_polar = parse_batch(json!({
        "label": "conflict-1",
        "steps": [{
            "id": "a", "name": "Array", "publish": true, "replace": null,
            "action": {
                "op": "array", "source": UUID_SRC, "kind": "linear", "count": 3,
                "offset": [10, 0, 0], "axis_origin": [0, 0, 0]
            }
        }]
    }));
    assert_eq!(
        linear_with_polar.validate(0.001),
        Err("conflicting_array_fields")
    );

    let polar_with_offset = parse_batch(json!({
        "label": "conflict-2",
        "steps": [{
            "id": "a", "name": "Array", "publish": true, "replace": null,
            "action": {
                "op": "array", "source": UUID_SRC, "kind": "polar", "count": 3,
                "offset": [10, 0, 0], "axis_origin": [0, 0, 0],
                "axis_direction": [0, 0, 1], "angle_degrees": 360
            }
        }]
    }));
    assert_eq!(
        polar_with_offset.validate(0.001),
        Err("conflicting_array_fields")
    );

    // Missing polar fields
    let missing_polar = parse_batch(json!({
        "label": "missing-polar",
        "steps": [{
            "id": "a", "name": "Array", "publish": true, "replace": null,
            "action": {
                "op": "array", "source": UUID_SRC, "kind": "polar", "count": 3,
                "axis_origin": [0, 0, 0], "angle_degrees": 180
            }
        }]
    }));
    assert_eq!(
        missing_polar.validate(0.001),
        Err("missing_polar_array_fields")
    );

    // Zero polar axis_direction / angle_degrees
    let zero_axis = parse_batch(json!({
        "label": "zero-axis",
        "steps": [{
            "id": "a", "name": "Array", "publish": true, "replace": null,
            "action": {
                "op": "array", "source": UUID_SRC, "kind": "polar", "count": 3,
                "axis_origin": [0, 0, 0], "axis_direction": [0, 0, 0], "angle_degrees": 180
            }
        }]
    }));
    assert_eq!(
        zero_axis.validate(0.001),
        Err("invalid_polar_array_axis_direction")
    );

    let zero_angle = parse_batch(json!({
        "label": "zero-angle",
        "steps": [{
            "id": "a", "name": "Array", "publish": true, "replace": null,
            "action": {
                "op": "array", "source": UUID_SRC, "kind": "polar", "count": 3,
                "axis_origin": [0, 0, 0], "axis_direction": [0, 0, 1], "angle_degrees": 0
            }
        }]
    }));
    assert_eq!(zero_angle.validate(0.001), Err("invalid_polar_array_angle"));

    // Array cannot replace a single UUID, cannot be unpublished, and cannot be a single source
    let mut replace_array = parse_batch(json!({
        "label": "replace-array",
        "steps": [{
            "id": "a", "name": "Array", "publish": true, "replace": UUID_SRC,
            "action": {"op": "array", "source": UUID_SRC, "kind": "linear", "count": 2, "offset": [5, 0, 0]}
        }]
    }));
    assert_eq!(
        replace_array.validate(0.001),
        Err("array_cannot_replace_object")
    );
    replace_array.steps[0].replace = None;
    replace_array.steps[0].publish = false;
    assert_eq!(
        replace_array.validate(0.001),
        Err("array_must_be_published")
    );

    let downstream = parse_batch(json!({
        "label": "downstream-array",
        "steps": [
            {"id": "a", "name": "Array", "publish": true, "replace": null,
             "action": {"op": "array", "source": UUID_SRC, "kind": "linear", "count": 2, "offset": [5, 0, 0]}},
            {"id": "m", "name": "Mirror", "publish": true, "replace": null,
             "action": {"op": "mirror", "source": "a", "origin": [0, 0, 0], "normal": [1, 0, 0]}}
        ]
    }));
    assert_eq!(
        downstream.validate(0.001),
        Err("array_step_cannot_be_single_source")
    );
}

#[test]
fn mirrored_solid_requires_orientation_fix_for_positive_volume_and_outward_normals() {
    let solid = OrientedSolid::from_box([1.0, 2.0, 3.0], [2.0, 4.0, 5.0]);
    let mirrored = mirror_oriented_solid(&solid, [0.0, 0.0, 0.0], [1.0, 0.0, 0.0], true).unwrap();
    assert!((mirrored.determinant + 1.0).abs() < 1e-12);
    assert!(mirrored.orientation_fixed);
    assert!(mirrored.airtight);
    assert!(mirrored.outward_normals_verified);
    assert!((mirrored.signed_volume - 40.0).abs() < 1e-12);
    assert_eq!(mirrored.face_types.get("PLANE"), Some(&6));

    // Verify receipt acceptance via Gate in Review mode -> single Undo serial
    let batch = parse_batch(json!({
        "label": "mirror-cyl",
        "steps": [
            {"id": "cyl", "name": "Cyl", "publish": false, "replace": null,
             "action": {"op": "cylinder", "center": [10, 0, 0], "radius": 2, "height": 5}},
            {"id": "mir", "name": "MirroredCyl", "publish": true, "replace": null,
             "action": {"op": "mirror", "source": "cyl", "origin": [0, 0, 0], "normal": [1, 0, 0]}}
        ]
    }));
    let mcp_args = Map::from_iter([
        ("request_id".into(), json!("req-mirror-1")),
        ("batch".into(), serde_json::to_value(&batch).unwrap()),
    ]);
    assert_eq!(modeling::validate_mcp("narwhal.model", &mcp_args), Ok(()));

    let mut gate = Gate::default();
    let staged = gate
        .stage(owner(), "mirror-1".into(), batch, context(0))
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let t = ticket(&staged);
    assert_eq!(
        gate.consume(&t, &context(0)),
        Err("modeling_approval_required")
    );
    gate.decide(&t, &context(0), true).unwrap();
    gate.consume(&t, &context(0)).unwrap();

    let vol = std::f64::consts::PI * 4.0 * 5.0;
    let expected_c =
        expected_mirror_centroid([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [10.0, 0.0, 2.5]).unwrap();
    assert_eq!(expected_c, [-10.0, 0.0, 2.5]);

    let receipt = json!({
        "applied": true,
        "undo_serial": 41,
        "objects": [{
            "step": "mir",
            "object_id": "22222222-2222-4222-8222-222222222222",
            "valid": true,
            "solid": true,
            "airtight": true,
            "volume": vol,
            "source_volume": vol,
            "source_solid": true,
            "face_types": {"CYLINDER": 1, "PLANE": 2},
            "source_face_types": {"CYLINDER": 1, "PLANE": 2},
            "orientation_fixed": true,
            "outward_normals_verified": true,
            "source_centroid": [10.0, 0.0, 2.5],
            "centroid": expected_c,
            "bounds": [[-12.0, -2.0, 0.0], [-8.0, 2.0, 5.0]]
        }]
    });
    gate.publication(&t, receipt, false).unwrap();
    assert_eq!(gate.evidence()["last_applied"], true);
}

#[test]
fn polar_and_linear_arrays_verify_n_copies_centroids_constraints_and_scope() {
    let linear_batch = parse_batch(json!({
        "label": "linear-array",
        "steps": [
            {"id": "src", "name": "Src", "publish": false, "replace": null,
             "action": {"op": "box", "origin": [0, 0, 0], "size": [2, 2, 2]}},
            {"id": "arr", "name": "Arr", "publish": true, "replace": null,
             "action": {"op": "array", "source": "src", "kind": "linear", "count": 4, "offset": [5, 0, 0]}}
        ]
    }));
    let linear_plan = array_transforms(
        ArrayKind::Linear,
        4,
        Some([5.0, 0.0, 0.0]),
        None,
        None,
        None,
        0.001,
    )
    .unwrap();
    let linear_centroids = expected_array_centroids(&linear_plan, [1.0, 1.0, 1.0]).unwrap();
    let linear_objects: Vec<Value> = (0..4)
        .map(|i| {
            let k = i + 1;
            let shift = (k as f64) * 5.0;
            json!({
                "step": "arr",
                "copy_index": k,
                "object_id": format!("33333333-3333-4333-8333-00000000000{k}"),
                "valid": true,
                "solid": true,
                "airtight": true,
                "volume": 8.0,
                "source_volume": 8.0,
                "source_solid": true,
                "face_types": {"PLANE": 6},
                "source_face_types": {"PLANE": 6},
                "source_centroid": [1.0, 1.0, 1.0],
                "centroid": linear_centroids[i],
                "bounds": [[shift, 0.0, 0.0], [shift + 2.0, 2.0, 2.0]]
            })
        })
        .collect();

    let envelope = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "arr".into(),
            check: ConstraintCheck::SolidAirtight {
                require_solid: true,
                require_airtight: true,
            },
        }],
    };
    let mut gate = Gate::default();
    gate.set_mode(Mode::Build).unwrap();
    gate.set_scope(ScopeGrantSpec {
        sources: vec![],
        replacements: vec![],
        operations: vec!["box".into(), "array".into(), "mirror".into()],
        max_outputs: 3, // < 4 copies: must refuse!
        context: context(0),
    })
    .unwrap();
    assert_eq!(
        gate.stage(
            owner(),
            "scope-too-small".into(),
            linear_batch.clone(),
            context(0)
        ),
        Err("modeling_scope_output_limit")
    );

    // 1 published primitive + 3-copy array = 4 > max_outputs (3): must refuse!
    let prim_plus_array = parse_batch(json!({
        "label": "prim-plus-array",
        "steps": [
            {"id": "p0", "name": "Prim", "publish": true, "replace": null,
             "action": {"op": "box", "origin": [0, 0, 0], "size": [1, 1, 1]}},
            {"id": "a1", "name": "Copies", "publish": true, "replace": null,
             "action": {"op": "array", "source": "p0", "kind": "linear", "count": 3, "offset": [3, 0, 0]}}
        ]
    }));
    assert_eq!(
        gate.stage(
            owner(),
            "scope-prim-plus-array".into(),
            prim_plus_array,
            context(0)
        ),
        Err("modeling_scope_output_limit")
    );

    // Out-of-scope source UUID must be refused by name for both mirror and array.
    let denied_uuid = "99999999-9999-4999-8999-999999999999";
    let denied_mirror = parse_batch(json!({
        "label": "denied-mirror",
        "steps": [{
            "id": "m_denied", "name": "Denied", "publish": true, "replace": null,
            "action": {"op": "mirror", "source": denied_uuid, "origin": [0, 0, 0], "normal": [1, 0, 0]}
        }]
    }));
    let denied_array = parse_batch(json!({
        "label": "denied-array",
        "steps": [{
            "id": "a_denied", "name": "Denied", "publish": true, "replace": null,
            "action": {"op": "array", "source": denied_uuid, "kind": "linear", "count": 2, "offset": [2, 0, 0]}
        }]
    }));
    assert_eq!(
        gate.stage(
            owner(),
            "scope-denied-mirror".into(),
            denied_mirror,
            context(0)
        ),
        Err("modeling_scope_source_denied")
    );
    assert_eq!(
        gate.stage(
            owner(),
            "scope-denied-array".into(),
            denied_array,
            context(0)
        ),
        Err("modeling_scope_source_denied")
    );

    // Oversized receipt (> 48_000 bytes) must be refused by check_modeling_receipt BEFORE undo.end().
    let big_output = json!({
        "applied": true,
        "undo_serial": 1,
        "objects": linear_objects,
        "pad": "x".repeat(49_000)
    });
    let receipt_reply = abi_call(json!({
        "op": "check_modeling_receipt",
        "batch": linear_batch,
        "output": big_output,
        "tolerance": 0.001,
        "require_planar": false
    }));
    assert_eq!(receipt_reply["status"], "failed");
    assert_eq!(receipt_reply["code"], "modeling_receipt_budget");
    gate.set_scope(ScopeGrantSpec {
        sources: vec![],
        replacements: vec![],
        operations: vec!["box".into(), "array".into()],
        max_outputs: 4,
        context: context(0),
    })
    .unwrap();
    let staged = gate
        .stage_with_constraints(
            owner(),
            "linear-ok".into(),
            linear_batch,
            context(0),
            Some(envelope),
        )
        .unwrap();
    let t = ticket(&staged);
    gate.consume(&t, &context(0)).unwrap();
    gate.publication(
        &t,
        json!({"applied": true, "undo_serial": 50, "objects": linear_objects}),
        false,
    )
    .unwrap();
    assert_eq!(gate.evidence()["object_results"], 4);

    // Polar array of 3 copies across 360° around Z -> 90°, 180°, 270°
    let polar_batch = parse_batch(json!({
        "label": "polar-array",
        "steps": [{
            "id": "p_arr", "name": "Polar", "publish": true, "replace": null,
            "action": {
                "op": "array", "source": UUID_SRC, "kind": "polar", "count": 3,
                "axis_origin": [0, 0, 0], "axis_direction": [0, 0, 1], "angle_degrees": 360
            }
        }]
    }));
    let polar_plan = array_transforms(
        ArrayKind::Polar,
        3,
        None,
        Some([0.0, 0.0, 0.0]),
        Some([0.0, 0.0, 1.0]),
        Some(360.0),
        0.001,
    )
    .unwrap();
    let polar_centroids = expected_array_centroids(&polar_plan, [10.0, 0.0, 2.5]).unwrap();
    let vol = std::f64::consts::PI * 4.0 * 5.0;
    let polar_objects: Vec<Value> = (0..3)
        .map(|i| {
            let k = i + 1;
            let c = polar_centroids[i];
            json!({
                "step": "p_arr",
                "copy_index": k,
                "object_id": format!("44444444-4444-4444-8444-00000000000{k}"),
                "valid": true,
                "solid": true,
                "airtight": true,
                "volume": vol,
                "source_volume": vol,
                "source_solid": true,
                "face_types": {"CYLINDER": 1, "PLANE": 2},
                "source_face_types": {"CYLINDER": 1, "PLANE": 2},
                "source_centroid": [10.0, 0.0, 2.5],
                "centroid": c,
                "bounds": [[c[0] - 2.0, c[1] - 2.0, 0.0], [c[0] + 2.0, c[1] + 2.0, 5.0]]
            })
        })
        .collect();
    assert_eq!(
        polar_batch.check_output(&json!({"applied": true, "objects": polar_objects}), 0.001),
        Ok(())
    );

    // Wrong centroid on one copy must refuse by name.
    let mut bad_polar = polar_objects;
    bad_polar[1]["centroid"] = json!([10.0, 0.0, 2.5]);
    assert_eq!(
        polar_batch.check_output(&json!({"applied": true, "objects": bad_polar}), 0.001),
        Err("modeling_array_centroid_unverified")
    );
}

#[test]
fn c_abi_dispatches_mirror_and_array_transform_plans() {
    let mir = abi_call(json!({
        "op": "mirror_transform_plan",
        "origin": [0.0, 0.0, 0.0],
        "normal": [0.0, 2.0, 0.0]
    }));
    assert_eq!(mir["status"], "mirror_transform_plan");
    assert_eq!(mir["plan"]["determinant"], -1.0);
    assert_eq!(mir["plan"]["requires_orientation_fix"], true);

    let arr = abi_call(json!({
        "op": "array_transform_plan",
        "kind": "polar",
        "count": 3,
        "axis_origin": [0.0, 0.0, 0.0],
        "axis_direction": [0.0, 0.0, 1.0],
        "angle_degrees": 360.0
    }));
    assert_eq!(arr["status"], "array_transform_plan");
    assert_eq!(arr["plan"]["count"], 3);
    assert_eq!(arr["plan"]["copies"].as_array().unwrap().len(), 3);
    assert_eq!(arr["plan"]["step_angle_degrees"], 90.0);

    // Check deterministic mirror_matrix directly too.
    let m = mirror_matrix([0.0, 0.0, 0.0], [0.0, 2.0, 0.0]).unwrap();
    assert_eq!(m.unit_normal, [0.0, 1.0, 0.0]);
}
