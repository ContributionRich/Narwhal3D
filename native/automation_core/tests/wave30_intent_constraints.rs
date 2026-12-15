//! Wave 30 integration tests: optional typed exact-geometry constraint
//! envelope bound outside `Batch` to one candidate modeling batch.
//!
//! Independent literal expected values only (e.g. cylinder r=2, h=5 ->
//! bounds [[-2,-2,0],[2,2,5]], dimensions [4,4,5], volume 20*pi). No mocks of
//! production evaluators, no native-vs-native comparisons, no network or host.

use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::modeling::{self, Batch, Context, Gate, Mode, Ticket};
use narwhal_automation::modeling_constraints::{
    ConstraintCheck, ConstraintEnvelope, MAX_CONSTRAINTS, StepConstraint,
};
use narwhal_automation::narwhal_workflow_json;
use narwhal_automation::provider::Provider;
use narwhal_automation::resume_capsule::ResumeDocumentState;
use serde_json::{Map, Value, json};

const UUID_1: &str = "00000000-0000-0000-0000-000000000001";
const UUID_2: &str = "00000000-0000-0000-0000-000000000002";
const CYL_R2_H5_VOLUME: f64 = 20.0 * std::f64::consts::PI;

fn ctx_with_fp(fp_char: char, undo_top_serial: u64) -> Context {
    Context {
        document_session: "doc-wave30".into(),
        fingerprint: fp_char.to_string().repeat(64),
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
        undo_ready: true,
        layer_available: true,
        undo_top_serial,
    }
}

fn binding() -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture".into(),
            endpoint: "http://127.0.0.1/v1".into(),
            credential_env: "NARWHAL_TEST_CREDENTIAL".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: "doc-wave30".into(),
        allow_reads: true,
    }
}

fn owner() -> Token {
    Token {
        conversation: 1,
        generation: 1,
        request: 1,
    }
}

fn ticket_of(v: &Value) -> Ticket {
    serde_json::from_value(v["ticket"].clone()).unwrap()
}

fn cylinder_batch() -> Batch {
    serde_json::from_value(json!({
        "label": "cylinder_r2_h5",
        "steps": [{
            "id": "cyl",
            "name": "Cylinder",
            "publish": true,
            "replace": null,
            "action": {"op": "cylinder", "center": [0.0, 0.0, 0.0], "radius": 2.0, "height": 5.0}
        }]
    }))
    .unwrap()
}

fn open_shell_extrude_batch() -> Batch {
    serde_json::from_value(json!({
        "label": "open_cyl_shell",
        "steps": [
            {
                "id": "base_circle",
                "name": "BaseCircle",
                "publish": false,
                "replace": null,
                "action": {"op": "circle", "center": [0.0, 0.0, 0.0], "radius": 2.0}
            },
            {
                "id": "cyl_shell",
                "name": "CylShell",
                "publish": true,
                "replace": null,
                "action": {
                    "op": "extrude",
                    "source": "base_circle",
                    "distance": 5.0,
                    "direction": [0.0, 0.0, 1.0],
                    "solid": false
                }
            }
        ]
    }))
    .unwrap()
}

fn curve_batch(closed: bool) -> Batch {
    serde_json::from_value(json!({
        "label": "curve_candidate",
        "steps": [{
            "id": "profile",
            "name": "Profile",
            "publish": true,
            "replace": null,
            "action": {
                "op": "curve",
                "points": [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0], [0.0, 4.0, 0.0]],
                "closed": closed
            }
        }]
    }))
    .unwrap()
}

fn cylinder_valid_receipt() -> Value {
    json!({
        "applied": true,
        "undo_serial": 11,
        "objects": [{
            "step": "cyl",
            "object_id": UUID_1,
            "valid": true,
            "type": "Brep",
            "solid": true,
            "airtight": true,
            "volume": CYL_R2_H5_VOLUME,
            "face_types": {"CYLINDER": 1, "PLANE": 2},
            "bounds": [[-2.0, -2.0, 0.0], [2.0, 2.0, 5.0]]
        }]
    })
}

fn cylinder_missing_cap_receipt(step_id: &str) -> Value {
    json!({
        "applied": true,
        "undo_serial": 12,
        "objects": [{
            "step": step_id,
            "object_id": UUID_1,
            "valid": true,
            "type": "Brep",
            "solid": true,
            "airtight": false,
            "volume": CYL_R2_H5_VOLUME,
            "face_types": {"CYLINDER": 1},
            "bounds": [[-2.0, -2.0, 0.0], [2.0, 2.0, 5.0]]
        }]
    })
}

fn ffi_exchange(handle: u64, payload: &Value) -> Value {
    let raw = payload.to_string();
    let mut out = vec![0u8; 524_288];
    let n = unsafe {
        narwhal_workflow_json(handle, raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    };
    assert!(n > 0, "ffi returned non-positive length {n}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn model_tool_reply(call_id: &str, batch: &Batch) -> String {
    let args = serde_json::to_string(batch).unwrap();
    json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {"name": "narwhal_model", "arguments": args}
                }]
            }
        }],
        "usage": {"completion_tokens": 12}
    })
    .to_string()
}

fn begin_and_accept_model_call(conv: &mut Conversation, call_id: &str, batch: &Batch) -> Token {
    let ready = conv
        .begin(
            binding(),
            Some("Create exact cylinder".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let completed = conv.complete(
        token.clone(),
        binding(),
        Some(model_tool_reply(call_id, batch)),
        None,
    );
    assert_eq!(completed["status"], "tool_calls");
    token
}

// ─── 1. Concrete acceptance: cylinder r=2, h=5 -> solid/airtight + 4x4x5 ─────

#[test]
fn cylinder_r2_h5_satisfies_solid_airtight_and_dimensions_4x4x5() {
    let batch = cylinder_batch();
    let envelope = ConstraintEnvelope {
        checks: vec![
            StepConstraint {
                step_id: "cyl".into(),
                check: ConstraintCheck::SolidAirtight {
                    require_solid: true,
                    require_airtight: true,
                },
            },
            StepConstraint {
                step_id: "cyl".into(),
                check: ConstraintCheck::AxisAlignedDimensions {
                    expected: [4.0, 4.0, 5.0],
                    tolerance: None,
                },
            },
        ],
    };

    // Preflight via FFI CheckModelingReceipt (the exact boundary called before ctx.undo.end()).
    let preflight = ffi_exchange(
        0,
        &json!({
            "op": "check_modeling_receipt",
            "batch": batch,
            "output": cylinder_valid_receipt(),
            "tolerance": 0.001,
            "require_planar": false,
            "constraints": envelope,
        }),
    );
    assert_eq!(preflight["status"], "modeling_geometry_checked");
    assert_eq!(preflight["constraints"]["satisfied"], true);
    assert_eq!(preflight["constraints"]["checks_passed"], 2);
    assert_eq!(
        preflight["constraints"]["scope"],
        "publication_receipt_scalars_only"
    );

    // Full conversation lifecycle through stage_modeling -> decide -> consume -> publication.
    let mut conv = Conversation::new(1, binding()).unwrap();
    let token = begin_and_accept_model_call(&mut conv, "call_cyl_ok", &batch);
    let ctx = ctx_with_fp('a', 0);

    let staged = conv
        .stage_modeling_with_constraints(
            token,
            binding(),
            "call_cyl_ok".into(),
            ctx.clone(),
            Some(envelope.clone()),
        )
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    assert_eq!(staged["constraints"], json!(envelope));
    let ticket = ticket_of(&staged);

    let expected_opt = Some(envelope.clone());
    let decided = conv
        .decide_modeling_with_constraints(
            ticket.clone(),
            binding(),
            ctx.clone(),
            true,
            Some(&expected_opt),
        )
        .unwrap();
    assert_eq!(decided["status"], "modeling_approved");

    let consumed = conv
        .consume_modeling_with_constraints(ticket.clone(), binding(), ctx, Some(&expected_opt))
        .unwrap();
    assert_eq!(consumed["status"], "modeling_consumed");
    assert_eq!(consumed["constraints"], json!(envelope));

    let recorded = conv
        .modeling_publication(ticket, binding(), cylinder_valid_receipt(), false)
        .unwrap();
    assert_eq!(recorded["status"], "modeling_recorded");
    assert_eq!(recorded["constraints"]["satisfied"], true);
    assert_eq!(recorded["constraints"]["checks_passed"], 2);
}

// ─── 2. Missing cap fails airtight even if face types look curved ────────────

#[test]
fn missing_cap_cylinder_fails_airtight_even_when_face_types_look_curved() {
    let cyl_batch = cylinder_batch();
    let cyl_envelope = ConstraintEnvelope {
        checks: vec![
            StepConstraint {
                step_id: "cyl".into(),
                check: ConstraintCheck::SolidAirtight {
                    require_solid: true,
                    require_airtight: true,
                },
            },
            StepConstraint {
                step_id: "cyl".into(),
                check: ConstraintCheck::AxisAlignedDimensions {
                    expected: [4.0, 4.0, 5.0],
                    tolerance: None,
                },
            },
        ],
    };

    // Direct evaluator must fail specifically on airtight: false.
    let missing_cap_cyl = cylinder_missing_cap_receipt("cyl");
    assert_eq!(
        cyl_envelope.evaluate(&cyl_batch, &missing_cap_cyl, 0.001),
        Err("constraint_airtight_unmet")
    );

    // Preflight CheckModelingReceipt (run before ctx.undo.end()) must refuse missing cap.
    let preflight = ffi_exchange(
        0,
        &json!({
            "op": "check_modeling_receipt",
            "batch": cyl_batch,
            "output": missing_cap_cyl,
            "tolerance": 0.001,
            "require_planar": false,
            "constraints": cyl_envelope,
        }),
    );
    assert_eq!(preflight["status"], "failed");
    assert_eq!(preflight["code"], "constraint_airtight_unmet");

    // Gate::publication on an open extruded shell (where Batch::check_output does NOT
    // independently require airtight:true) must also refuse via the bound constraint envelope.
    let shell_batch = open_shell_extrude_batch();
    let shell_envelope = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "cyl_shell".into(),
            check: ConstraintCheck::SolidAirtight {
                require_solid: true,
                require_airtight: true,
            },
        }],
    };
    let mut gate = Gate::default();
    let ctx = ctx_with_fp('b', 0);
    let staged = gate
        .stage_with_constraints(
            owner(),
            "open_shell".into(),
            shell_batch,
            ctx.clone(),
            Some(shell_envelope),
        )
        .unwrap();
    let ticket = ticket_of(&staged);
    gate.decide(&ticket, &ctx, true).unwrap();
    gate.consume(&ticket, &ctx).unwrap();
    assert_eq!(
        gate.publication(&ticket, cylinder_missing_cap_receipt("cyl_shell"), false),
        Err("constraint_airtight_unmet")
    );
}

// ─── 3. Open curve fails required closed; degree bounds enforced ─────────────

#[test]
fn open_curve_fails_required_closed_and_degree_bounds_enforced() {
    let open_batch = curve_batch(false);
    let closed_required = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "profile".into(),
            check: ConstraintCheck::Curve {
                require_closed: Some(true),
                min_degree: Some(3),
                max_degree: Some(3),
            },
        }],
    };

    let open_receipt = json!({
        "applied": true,
        "undo_serial": 1,
        "objects": [{
            "step": "profile",
            "object_id": UUID_1,
            "valid": true,
            "type": "NurbsCurve",
            "closed": false,
            "degree": 3,
            "bounds": [[0.0, 0.0, 0.0], [4.0, 4.0, 0.0]]
        }]
    });
    assert_eq!(
        closed_required.evaluate(&open_batch, &open_receipt, 0.001),
        Err("constraint_curve_closure_unmet")
    );

    let closed_deg2_receipt = json!({
        "applied": true,
        "undo_serial": 2,
        "objects": [{
            "step": "profile",
            "object_id": UUID_1,
            "valid": true,
            "type": "NurbsCurve",
            "closed": true,
            "degree": 2,
            "bounds": [[0.0, 0.0, 0.0], [4.0, 4.0, 0.0]]
        }]
    });
    assert_eq!(
        closed_required.evaluate(&open_batch, &closed_deg2_receipt, 0.001),
        Err("constraint_curve_degree_unmet")
    );

    let closed_deg4_receipt = json!({
        "applied": true,
        "undo_serial": 3,
        "objects": [{
            "step": "profile",
            "object_id": UUID_1,
            "valid": true,
            "type": "NurbsCurve",
            "closed": true,
            "degree": 4,
            "bounds": [[0.0, 0.0, 0.0], [4.0, 4.0, 0.0]]
        }]
    });
    assert_eq!(
        closed_required.evaluate(&open_batch, &closed_deg4_receipt, 0.001),
        Err("constraint_curve_degree_unmet")
    );

    let closed_deg3_receipt = json!({
        "applied": true,
        "undo_serial": 4,
        "objects": [{
            "step": "profile",
            "object_id": UUID_1,
            "valid": true,
            "type": "NurbsCurve",
            "closed": true,
            "degree": 3,
            "bounds": [[0.0, 0.0, 0.0], [4.0, 4.0, 0.0]]
        }]
    });
    let report = closed_required
        .evaluate(&open_batch, &closed_deg3_receipt, 0.001)
        .unwrap();
    assert!(report.satisfied);
    assert_eq!(report.checks_passed, 1);
}

// ─── 4. Axis-aligned dimensions & document-unit tolerance ────────────────────

#[test]
fn axis_aligned_dimensions_respect_document_and_explicit_tolerance() {
    let batch = cylinder_batch();
    let doc_tol_env = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "cyl".into(),
            check: ConstraintCheck::AxisAlignedDimensions {
                expected: [4.0, 4.0, 5.0],
                tolerance: None,
            },
        }],
    };

    // Within 0.001 document tolerance -> pass.
    let mut within_tol = cylinder_valid_receipt();
    within_tol["objects"][0]["bounds"] = json!([[-2.0004, -2.0, 0.0], [2.0004, 2.0, 5.0]]);
    assert!(doc_tol_env.evaluate(&batch, &within_tol, 0.001).is_ok());

    // Outside 0.001 document tolerance (4.002 vs 4.0) -> fail.
    let mut outside_tol = cylinder_valid_receipt();
    outside_tol["objects"][0]["bounds"] = json!([[-2.001, -2.0, 0.0], [2.001, 2.0, 5.0]]);
    assert_eq!(
        doc_tol_env.evaluate(&batch, &outside_tol, 0.001),
        Err("constraint_dimensions_unmet")
    );

    // Explicit looser tolerance 0.005 in document units -> passes 4.002.
    let explicit_tol_env = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "cyl".into(),
            check: ConstraintCheck::AxisAlignedDimensions {
                expected: [4.0, 4.0, 5.0],
                tolerance: Some(0.005),
            },
        }],
    };
    assert!(
        explicit_tol_env
            .evaluate(&batch, &outside_tol, 0.001)
            .is_ok()
    );

    // Negative expected dimension or non-positive tolerance is refused at validate.
    let neg_dim = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "cyl".into(),
            check: ConstraintCheck::AxisAlignedDimensions {
                expected: [-4.0, 4.0, 5.0],
                tolerance: None,
            },
        }],
    };
    assert_eq!(
        neg_dim.validate(&batch, 0.001),
        Err("invalid_constraint_spec")
    );

    let zero_tol = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "cyl".into(),
            check: ConstraintCheck::AxisAlignedDimensions {
                expected: [4.0, 4.0, 5.0],
                tolerance: Some(0.0),
            },
        }],
    };
    assert_eq!(
        zero_tol.validate(&batch, 0.001),
        Err("invalid_constraint_spec")
    );
}

// ─── 5. Unsupported / unknown checks refuse by name, never downgraded ────────

#[test]
fn unsupported_and_unknown_constraints_refuse_by_name_never_downgraded() {
    let batch = cylinder_batch();
    let cases = [
        (
            json!({"kind": "minimum_wall_thickness", "min_mm": 1.5}),
            "constraint_unavailable_minimum_wall_thickness",
        ),
        (
            json!({"kind": "aesthetic", "style": "sleek"}),
            "constraint_unavailable_aesthetic",
        ),
        (
            json!({"kind": "global_continuity", "order": "G2"}),
            "constraint_unavailable_global_continuity",
        ),
        (
            json!({"kind": "curvature_fairness", "max_k": 0.1}),
            "unknown_constraint_check",
        ),
    ];

    for (raw_check, expected_code) in cases {
        let env: ConstraintEnvelope = serde_json::from_value(json!({
            "checks": [{"step_id": "cyl", "check": raw_check}]
        }))
        .unwrap();
        assert_eq!(env.validate(&batch, 0.001), Err(expected_code));
        assert_eq!(
            env.evaluate(&batch, &cylinder_valid_receipt(), 0.001),
            Err(expected_code)
        );

        // Also refused by name through the FFI CheckModelingReceipt entry point.
        let ffi_resp = ffi_exchange(
            0,
            &json!({
                "op": "check_modeling_receipt",
                "batch": batch,
                "output": cylinder_valid_receipt(),
                "tolerance": 0.001,
                "require_planar": false,
                "constraints": {"checks": [{"step_id": "cyl", "check": raw_check}]},
            }),
        );
        assert_eq!(ffi_resp["status"], "failed");
        assert_eq!(ffi_resp["code"], expected_code);
    }

    // Extra unknown fields on envelope, step constraint, or supported check are strictly rejected.
    assert!(
        serde_json::from_value::<ConstraintEnvelope>(json!({
            "checks": [{"step_id": "cyl", "check": {"kind": "solid_airtight", "require_solid": true, "require_airtight": true}}],
            "extra_field": true
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<ConstraintEnvelope>(json!({
            "checks": [{"step_id": "cyl", "extra": 1, "check": {"kind": "solid_airtight", "require_solid": true, "require_airtight": true}}]
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<ConstraintEnvelope>(json!({
            "checks": [{"step_id": "cyl", "check": {"kind": "solid_airtight", "require_solid": true, "require_airtight": true, "downgrade": true}}]
        }))
        .is_err()
    );
}

// ─── 6. Size limit (16 checks) & explicitly published step targeting ─────────

#[test]
fn budget_16_checks_limit_and_published_step_targeting() {
    let batch = open_shell_extrude_batch();

    // Empty envelope refused.
    let empty = ConstraintEnvelope { checks: vec![] };
    assert_eq!(
        empty.validate(&batch, 0.001),
        Err("empty_constraint_envelope")
    );

    // Exactly 16 checks on a published step accepted.
    let check_item = StepConstraint {
        step_id: "cyl_shell".into(),
        check: ConstraintCheck::SolidAirtight {
            require_solid: true,
            require_airtight: true,
        },
    };
    let max_ok = ConstraintEnvelope {
        checks: vec![check_item.clone(); MAX_CONSTRAINTS],
    };
    assert_eq!(max_ok.validate(&batch, 0.001), Ok(()));

    // 17 checks refused with constraint_budget.
    let over_budget = ConstraintEnvelope {
        checks: vec![check_item; MAX_CONSTRAINTS + 1],
    };
    assert_eq!(
        over_budget.validate(&batch, 0.001),
        Err("constraint_budget")
    );

    // Unpublished intermediate step ("base_circle", publish: false) is refused.
    let targeting_unpublished = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "base_circle".into(),
            check: ConstraintCheck::Curve {
                require_closed: Some(true),
                min_degree: None,
                max_degree: None,
            },
        }],
    };
    assert_eq!(
        targeting_unpublished.validate(&batch, 0.001),
        Err("constraint_target_not_published")
    );

    // Unknown step ID refused.
    let targeting_missing = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "nonexistent".into(),
            check: ConstraintCheck::SolidAirtight {
                require_solid: true,
                require_airtight: true,
            },
        }],
    };
    assert_eq!(
        targeting_missing.validate(&batch, 0.001),
        Err("constraint_target_not_published")
    );

    // Non-geometry step (create_layer) refused.
    let layer_batch: Batch = serde_json::from_value(json!({
        "label": "layer",
        "steps": [{
            "id": "lyr",
            "name": "Layer",
            "publish": true,
            "replace": null,
            "action": {"op": "create_layer", "name": "Parts", "parent_id": null, "color": null}
        }]
    }))
    .unwrap();
    let targeting_layer = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "lyr".into(),
            check: ConstraintCheck::SolidAirtight {
                require_solid: true,
                require_airtight: true,
            },
        }],
    };
    assert_eq!(
        targeting_layer.validate(&layer_batch, 0.001),
        Err("constraint_target_not_published")
    );
}

// ─── 7. Changed envelope requires fresh review; no ticket reuse ──────────────

#[test]
fn changed_envelope_requires_fresh_review_and_cannot_reuse_approved_ticket() {
    let batch = cylinder_batch();
    let env_1 = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "cyl".into(),
            check: ConstraintCheck::AxisAlignedDimensions {
                expected: [4.0, 4.0, 5.0],
                tolerance: None,
            },
        }],
    };
    let env_2 = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "cyl".into(),
            check: ConstraintCheck::AxisAlignedDimensions {
                expected: [4.0, 4.0, 6.0],
                tolerance: None,
            },
        }],
    };

    let mut conv = Conversation::new(1, binding()).unwrap();
    let token = begin_and_accept_model_call(&mut conv, "call_env_1", &batch);
    let ctx = ctx_with_fp('c', 0);

    let staged = conv
        .stage_modeling_with_constraints(
            token,
            binding(),
            "call_env_1".into(),
            ctx.clone(),
            Some(env_1.clone()),
        )
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let ticket = ticket_of(&staged);

    // Approving with a different envelope is refused.
    let opt_env_2 = Some(env_2.clone());
    assert_eq!(
        conv.decide_modeling_with_constraints(
            ticket.clone(),
            binding(),
            ctx.clone(),
            true,
            Some(&opt_env_2)
        ),
        Err("constraint_envelope_changed")
    );

    // Approving with the exact staged envelope succeeds.
    let opt_env_1 = Some(env_1);
    conv.decide_modeling_with_constraints(
        ticket.clone(),
        binding(),
        ctx.clone(),
        true,
        Some(&opt_env_1),
    )
    .unwrap();

    // Attempting to consume the approved ticket with a changed envelope OR explicit None is refused.
    assert_eq!(
        conv.consume_modeling_with_constraints(
            ticket.clone(),
            binding(),
            ctx.clone(),
            Some(&opt_env_2)
        ),
        Err("constraint_envelope_changed")
    );
    let explicit_none: Option<ConstraintEnvelope> = None;
    assert_eq!(
        conv.consume_modeling_with_constraints(
            ticket.clone(),
            binding(),
            ctx.clone(),
            Some(&explicit_none)
        ),
        Err("constraint_envelope_changed")
    );

    // Attempting to re-stage the same call_id with env_2 is refused as replayed.
    let token_same = Token {
        conversation: 1,
        generation: 1,
        request: 1,
    };
    assert_eq!(
        conv.stage_modeling_with_constraints(
            token_same,
            binding(),
            "call_env_1".into(),
            ctx.clone(),
            Some(env_2.clone())
        ),
        Err("modeling_call_replayed")
    );

    // Changing the envelope requires a fresh call_id and fresh review ticket.
    let mut conv_fresh = Conversation::new(2, binding()).unwrap();
    let tok_fresh = begin_and_accept_model_call(&mut conv_fresh, "call_env_2", &batch);
    let fresh_staged = conv_fresh
        .stage_modeling_with_constraints(
            tok_fresh,
            binding(),
            "call_env_2".into(),
            ctx,
            Some(env_2),
        )
        .unwrap();
    assert_eq!(fresh_staged["status"], "modeling_review_required");
    assert_ne!(ticket_of(&fresh_staged), ticket);
}

// ─── 8. Mandatory lifecycle controls (stale, rebind, cancel, replay, MCP, capsule) ──

#[test]
fn mandatory_lifecycle_controls_stale_rebind_cancel_replay_mcp_and_capsule() {
    let batch = cylinder_batch();
    let env = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "cyl".into(),
            check: ConstraintCheck::SolidAirtight {
                require_solid: true,
                require_airtight: true,
            },
        }],
    };

    // 8a. Stale document fingerprint R1 -> R2 refuses decide/consume.
    let mut conv = Conversation::new(1, binding()).unwrap();
    let tok = begin_and_accept_model_call(&mut conv, "stale_1", &batch);
    let r1 = ctx_with_fp('1', 0);
    let r2 = ctx_with_fp('2', 0);
    let staged = conv
        .stage_modeling_with_constraints(tok, binding(), "stale_1".into(), r1, Some(env.clone()))
        .unwrap();
    let ticket = ticket_of(&staged);
    assert_eq!(
        conv.decide_modeling(ticket, binding(), r2, true),
        Err("modeling_context_stale")
    );

    // 8b. Replaced session (rebind) refuses old ticket.
    let mut conv2 = Conversation::new(1, binding()).unwrap();
    let tok2 = begin_and_accept_model_call(&mut conv2, "rebind_1", &batch);
    let ctx = ctx_with_fp('3', 0);
    let staged2 = conv2
        .stage_modeling_with_constraints(
            tok2,
            binding(),
            "rebind_1".into(),
            ctx.clone(),
            Some(env.clone()),
        )
        .unwrap();
    let ticket2 = ticket_of(&staged2);
    conv2.rebind(binding()).unwrap();
    assert_eq!(
        conv2.decide_modeling(ticket2, binding(), ctx.clone(), true),
        Err("stale_modeling_ticket")
    );

    // 8c. Disconnect / close over FFI prevents publishing a queued/staged operation.
    let created = ffi_exchange(0, &json!({"op": "create", "binding": binding()}));
    let handle = created["handle"].as_u64().unwrap();
    let ext_staged = ffi_exchange(
        handle,
        &json!({
            "op": "external_modeling",
            "binding": binding(),
            "request_id": "mcp_close_1",
            "batch": batch,
            "context": ctx,
            "constraints": env,
        }),
    );
    assert_eq!(ext_staged["status"], "modeling_review_required");
    let ext_ticket = ext_staged["ticket"].clone();
    let closed = ffi_exchange(handle, &json!({"op": "close"}));
    assert_eq!(closed["status"], "closed");
    let late_decide = ffi_exchange(
        handle,
        &json!({
            "op": "decide_modeling",
            "ticket": ext_ticket,
            "binding": binding(),
            "current": ctx,
            "allow": true,
        }),
    );
    assert_eq!(late_decide["status"], "failed");
    assert_eq!(late_decide["code"], "unknown_session");

    // 8d. Duplicate consume & duplicate publication refused with zero second effects.
    let mut conv3 = Conversation::new(1, binding()).unwrap();
    let tok3 = begin_and_accept_model_call(&mut conv3, "dup_1", &batch);
    let staged3 = conv3
        .stage_modeling_with_constraints(
            tok3,
            binding(),
            "dup_1".into(),
            ctx.clone(),
            Some(env.clone()),
        )
        .unwrap();
    let ticket3 = ticket_of(&staged3);
    conv3
        .decide_modeling(ticket3.clone(), binding(), ctx.clone(), true)
        .unwrap();
    conv3
        .consume_modeling(ticket3.clone(), binding(), ctx.clone())
        .unwrap();
    assert_eq!(
        conv3.consume_modeling(ticket3.clone(), binding(), ctx.clone()),
        Err("modeling_approval_required")
    );
    conv3
        .modeling_publication(ticket3.clone(), binding(), cylinder_valid_receipt(), false)
        .unwrap();
    assert_eq!(
        conv3.modeling_publication(ticket3, binding(), cylinder_valid_receipt(), false),
        Err("modeling_publication_spent")
    );

    // 8e. MCP mcp_schema exposes optional constraints (not in required) and validate_mcp
    // accepts valid constraints, refuses unknown/unavailable/extra keys;
    // external_modeling_with_constraints enforces Review even after Build mode.
    let mcp_model_schema = modeling::mcp_schema("narwhal.model");
    assert_eq!(mcp_model_schema["required"], json!(["request_id", "batch"]));
    assert_eq!(mcp_model_schema["additionalProperties"], json!(false));
    assert_eq!(
        mcp_model_schema["properties"]["constraints"],
        json!({"anyOf": [narwhal_automation::modeling_constraints::schema(), {"type": "null"}]})
    );

    let mut mcp_ok = Map::new();
    mcp_ok.insert("request_id".into(), json!("mcp_req_1"));
    mcp_ok.insert("batch".into(), json!(batch));
    mcp_ok.insert("constraints".into(), json!(env));
    assert_eq!(modeling::validate_mcp("narwhal.model", &mcp_ok), Ok(()));

    let mut mcp_unavail = mcp_ok.clone();
    mcp_unavail.insert(
        "constraints".into(),
        json!({"checks": [{"step_id": "cyl", "check": {"kind": "minimum_wall_thickness", "min_mm": 1.0}}]}),
    );
    assert_eq!(
        modeling::validate_mcp("narwhal.model", &mcp_unavail),
        Err("constraint_unavailable_minimum_wall_thickness")
    );

    let mut mcp_extra = mcp_ok;
    mcp_extra.insert("mode".into(), json!("build"));
    assert_eq!(
        modeling::validate_mcp("narwhal.model", &mcp_extra),
        Err("invalid_arguments")
    );

    let mut mcp_conv = Conversation::new(1, binding()).unwrap();
    mcp_conv.modeling_mode(Mode::Build).unwrap();
    let mcp_staged = mcp_conv
        .external_modeling_with_constraints(
            binding(),
            "mcp_review_1".into(),
            batch.clone(),
            ctx.clone(),
            Some(env.clone()),
        )
        .unwrap();
    assert_eq!(mcp_staged["status"], "modeling_review_required");
    assert_eq!(mcp_staged["mode"], "review");

    // 8f. Failure after first publication records honest rollback / unconfirmed restoration.
    let mcp_ticket = ticket_of(&mcp_staged);
    mcp_conv
        .decide_modeling(mcp_ticket.clone(), binding(), ctx.clone(), true)
        .unwrap();
    mcp_conv
        .consume_modeling(mcp_ticket.clone(), binding(), ctx.clone())
        .unwrap();
    let unconfirmed_err = json!({
        "code": "modeling_publication_failed",
        "reason": "constraint_airtight_unmet",
        "failed_step": "cyl",
        "applied": null,
        "rollback_confirmed": false,
        "retry_safe": false,
    });
    mcp_conv
        .modeling_publication(mcp_ticket.clone(), binding(), unconfirmed_err.clone(), true)
        .unwrap();
    let res = mcp_conv.modeling_result(mcp_ticket).unwrap();
    assert_eq!(res["result"]["is_error"], true);
    assert_eq!(
        res["result"]["output"],
        json!({
            "code": "modeling_publication_failed", "reason": "constraint_airtight_unmet",
            "failed_step": "cyl", "applied": null, "phase": "publishing",
            "rollback_confirmed": false, "rollback_state": "rollback_unconfirmed", "retry_safe": false,
            "step_report": {
                "failed_step": "cyl", "phase": "publishing", "rollback_state": "rollback_unconfirmed",
                "untouched_descendants": [], "not_executed_steps": [],
                "steps": [{"step_id": "cyl", "name": "Cylinder", "publish": true,
                           "status": "failed", "blocked_by": null, "direct_dependencies": []}]
            }
        })
    );

    // 8g. Exported & imported resume capsule carries zero tickets, approval, Build, or constraints.
    let capsule = conv3
        .export_resume_capsule(
            Some(ctx.fingerprint.clone()),
            Some("Millimeters".into()),
            Some(11),
            vec![],
        )
        .unwrap();
    assert!(!capsule.authority_carried);
    assert!(capsule.requires_fresh_authority);
    let capsule_json = serde_json::to_string(&capsule).unwrap();
    assert!(!capsule_json.contains("constraints"));
    let mut resumed = Conversation::new(9, binding()).unwrap();
    let resume_state = ResumeDocumentState {
        existing_object_ids_complete: None,
        document_context: "doc-wave30".into(),
        document_fingerprint: ctx.fingerprint,
        units: "Millimeters".into(),
        undo_top_serial: Some(11),
        existing_object_ids: vec![UUID_1.into(), UUID_2.into()],
        current_read_verified: true,
    };
    let parsed_capsule =
        narwhal_automation::resume_capsule::ResumeCapsule::parse_json(&capsule_json).unwrap();
    let resumed_info = resumed
        .resume_from_capsule(binding(), parsed_capsule, resume_state)
        .unwrap();
    assert_eq!(resumed_info["authority_carried"], false);
    assert_eq!(resumed_info["modeling_mode"], "review");
}

#[test]
fn constrained_lifecycle_preserves_timeline_and_cancellation_without_second_authority() {
    let env = ConstraintEnvelope {
        checks: vec![StepConstraint {
            step_id: "cyl".into(),
            check: ConstraintCheck::SolidAirtight {
                require_solid: true,
                require_airtight: true,
            },
        }],
    };
    let expected = Some(env.clone());
    let ctx = ctx_with_fp('a', 0);
    let mut conv = Conversation::new(99, binding()).unwrap();
    let staged = conv
        .external_modeling_with_constraints(
            binding(),
            "constrained_timeline".into(),
            cylinder_batch(),
            ctx.clone(),
            expected.clone(),
        )
        .unwrap();
    let ticket = ticket_of(&staged);
    assert_eq!(conv.receipt_timeline()["last_state"], "staged");
    conv.decide_modeling_with_constraints(
        ticket.clone(),
        binding(),
        ctx.clone(),
        true,
        Some(&expected),
    )
    .unwrap();
    assert_eq!(conv.receipt_timeline()["last_state"], "reviewed");
    let consumed = conv
        .consume_modeling_with_constraints(ticket.clone(), binding(), ctx.clone(), Some(&expected))
        .unwrap();
    assert_eq!(consumed["constraints"], json!(env));
    assert_eq!(conv.receipt_timeline()["last_state"], "unconfirmed");
    assert_eq!(conv.receipt_timeline()["event_count"], 3);
    assert_eq!(conv.receipt_timeline()["committed_count"], 0);
    assert_eq!(
        conv.cancel_external_modeling(binding(), "constrained_timeline".into())
            .unwrap()["status"],
        "too_late"
    );
    let published = conv
        .modeling_publication(ticket.clone(), binding(), cylinder_valid_receipt(), false)
        .unwrap();
    assert_eq!(published["constraints"]["satisfied"], true);
    assert_eq!(conv.receipt_timeline()["last_state"], "publisher_confirmed");
    assert_eq!(conv.receipt_timeline()["event_count"], 4);
    assert_eq!(conv.receipt_timeline()["committed_count"], 1);
    assert!(
        conv.consume_modeling(ticket.clone(), binding(), ctx.clone())
            .is_err()
    );
    assert!(
        conv.modeling_publication(ticket, binding(), cylinder_valid_receipt(), false)
            .is_err()
    );
    assert_eq!(conv.receipt_timeline()["event_count"], 4);

    let staged = conv
        .external_modeling_with_constraints(
            binding(),
            "constrained_cancel".into(),
            cylinder_batch(),
            ctx.clone(),
            expected.clone(),
        )
        .unwrap();
    let ticket = ticket_of(&staged);
    let result = conv
        .cancel_external_modeling(binding(), "constrained_cancel".into())
        .unwrap();
    assert_eq!(result["cancelled"], true);
    assert_eq!(result["applied"], false);
    assert_eq!(result["rollback_claimed"], false);
    assert_eq!(conv.receipt_timeline()["last_state"], "refused");
    assert_eq!(conv.receipt_timeline()["committed_count"], 1);
    assert_eq!(
        conv.decide_modeling_with_constraints(
            ticket.clone(),
            binding(),
            ctx.clone(),
            true,
            Some(&expected)
        ),
        Err("modeling_ticket_cancelled")
    );
    assert_eq!(
        conv.consume_modeling_with_constraints(ticket, binding(), ctx, Some(&expected)),
        Err("modeling_ticket_cancelled")
    );
}
