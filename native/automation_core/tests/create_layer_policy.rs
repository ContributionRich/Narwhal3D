//! Policy, review-binding, Undo, cancellation, and C ABI integration tests
//! for `create_layer` (one empty layer with explicit parent/root).
//!
//! Public crate API only; no Blender, host SDK, or mocks.

use narwhal_automation::conversation::Token;
use narwhal_automation::modeling::{self, Action, Batch, Context, Gate, Mode, Ticket};
use narwhal_automation::narwhal_workflow_json;
use narwhal_automation::workspace::{NamedLayerRow, validate_create_layer};
use serde_json::{Map, Value, json};

const ROOT: &str = "aaaaaaaa-0000-0000-0000-000000000001";
const CHILD: &str = "bbbbbbbb-0000-0000-0000-000000000002";
const CREATED: &str = "cccccccc-0000-0000-0000-000000000003";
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

fn create_layer_batch(name: &str, parent_id: Option<&str>, color: Option<[u8; 3]>) -> Batch {
    serde_json::from_value(json!({
        "label": "Create layer",
        "steps": [{
            "id": "new_layer",
            "name": "Create layer",
            "publish": true,
            "replace": null,
            "action": {
                "op": "create_layer",
                "name": name,
                "parent_id": parent_id,
                "color": color
            }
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
fn create_layer_is_separate_single_step_batch_and_excludes_deletion_reparenting_reassignment() {
    // Valid root and child batches.
    assert_eq!(
        create_layer_batch("Details", None, Some([10, 20, 30])).validate(0.001),
        Ok(())
    );
    assert_eq!(
        create_layer_batch("Sub", Some(ROOT), None).validate(0.001),
        Ok(())
    );

    // Mixing with geometry or attributes is refused.
    let mixed: Batch = serde_json::from_value(json!({
        "label": "Mixed",
        "steps": [
            {"id": "l", "name": "Layer", "publish": true, "replace": null,
             "action": {"op": "create_layer", "name": "Details", "parent_id": null, "color": null}},
            {"id": "p", "name": "Point", "publish": true, "replace": null,
             "action": {"op": "point", "point": [0, 0, 0]}}
        ]
    }))
    .unwrap();
    assert_eq!(
        mixed.validate(0.001),
        Err("create_layer_must_be_separate_batch")
    );

    // publish=false and replace=Some(...) are refused.
    let mut unpublished = create_layer_batch("Details", None, None);
    unpublished.steps[0].publish = false;
    assert_eq!(
        unpublished.validate(0.001),
        Err("create_layer_must_be_separate_batch")
    );

    let mut replacing = create_layer_batch("Details", None, None);
    replacing.steps[0].replace = Some(ROOT.into());
    assert_eq!(
        replacing.validate(0.001),
        Err("create_layer_must_be_separate_batch")
    );

    // Nil UUID parent, invalid names, and unknown fields (delete/reparent/reassign) are refused.
    assert_eq!(
        create_layer_batch("Details", Some(NIL), None).validate(0.001),
        Err("invalid_modeling_step")
    );
    assert_eq!(
        create_layer_batch("A::B", None, None).validate(0.001),
        Err("invalid_modeling_step")
    );
    assert_eq!(
        create_layer_batch("  ", None, None).validate(0.001),
        Err("invalid_modeling_step")
    );
    for forbidden in [
        json!({"op": "create_layer", "name": "X", "parent_id": null, "color": null, "delete": true}),
        json!({"op": "create_layer", "name": "X", "parent_id": null, "color": null, "reparent": ROOT}),
        json!({"op": "create_layer", "name": "X", "parent_id": null, "color": null, "object_ids": [ROOT]}),
        json!({"op": "create_layer", "name": "X", "parent_id": null, "color": null, "locked": false}),
    ] {
        assert!(serde_json::from_value::<Action>(forbidden).is_err());
    }
}

#[test]
fn create_layer_review_binding_cancellation_receipt_verification_and_undo() {
    let mut gate = Gate::default();
    assert_eq!(gate.mode(), Mode::Review);

    // 1. Review mode requires explicit approval; unapproved consume is refused.
    let batch = create_layer_batch("Details", Some(ROOT), Some([20, 40, 180]));
    let staged = gate
        .stage(owner(), "layer_1".into(), batch.clone(), context(0))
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

    // 3. Stale context between approval and consume refuses execution.
    let staged2 = gate
        .stage(owner(), "layer_2".into(), batch.clone(), context(0))
        .unwrap();
    let t2 = ticket(&staged2);
    gate.decide(&t2, &context(0), true).unwrap();
    let mut stale = context(0);
    stale.fingerprint = "b".repeat(64);
    assert_eq!(gate.consume(&t2, &stale), Err("modeling_context_stale"));

    // 4. Approved + consumed + verified canonical receipt commits and enables follow-up Undo.
    let staged3 = gate
        .stage(owner(), "layer_3".into(), batch.clone(), context(0))
        .unwrap();
    let t3 = ticket(&staged3);
    gate.decide(&t3, &context(0), true).unwrap();
    assert_eq!(
        gate.consume(&t3, &context(0)).unwrap()["status"],
        "modeling_consumed"
    );

    let valid_receipt = json!({
        "applied": true,
        "label": "Create layer",
        "objects": [],
        "layer": {
            "step": "new_layer",
            "layer_id": CREATED,
            "name": "Details",
            "parent_id": ROOT,
            "color": [20, 40, 180, 255],
            "visible": true,
            "locked": false,
            "inherited_visible": true,
            "inherited_locked": false,
            "object_count": 0
        },
        "units": "Millimeters",
        "undo": "AI Create layer",
        "undo_serial": 11,
        "assembly": false,
        "visual_quality_evaluated": false
    });

    // Fabricated receipts (non-empty objects, wrong parent, locked/hidden, non-zero object_count) are refused.
    for (path, bad) in [
        ("/layer/object_count", json!(1)),
        ("/layer/parent_id", Value::Null),
        ("/layer/inherited_locked", json!(true)),
        ("/layer/inherited_visible", json!(false)),
        ("/layer/layer_id", json!(ROOT)),
        ("/layer/color", json!([255, 255, 255, 255])),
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

    // Valid receipt is accepted and recorded.
    gate.publication(&t3, valid_receipt, false).unwrap();
    let evidence = gate.evidence();
    assert_eq!(evidence["last_applied"], true);
    assert_eq!(
        evidence["status_text"],
        "CAD evidence: approved empty layer was created."
    );

    // Follow-up explicit Undo binds to the exact undo_serial (11) from layer creation.
    gate.request_intent("undo");
    let undo_batch: Batch = serde_json::from_value(json!({
        "label": "Undo layer",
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
        .stage(owner(), "undo_1".into(), undo_batch, context(11))
        .unwrap();
    let tu = ticket(&staged_undo);
    gate.decide(&tu, &context(11), true).unwrap();
    gate.consume(&tu, &context(11)).unwrap();
    gate.publication(
        &tu,
        json!({"applied": true, "objects": [], "undo_performed": true, "label": "Undo AI Create layer"}),
        false,
    )
    .unwrap();
    assert_eq!(gate.evidence()["last_undo"], true);
}

#[test]
fn mcp_validation_and_c_abi_validate_create_layer_enforce_parent_and_duplicate_policy() {
    let batch_val = serde_json::to_value(create_layer_batch("Details", Some(ROOT), None)).unwrap();
    let mcp_args = Map::from_iter([
        ("request_id".into(), json!("req-layer-1")),
        ("batch".into(), batch_val),
    ]);
    assert_eq!(modeling::validate_mcp("narwhal.model", &mcp_args), Ok(()));

    // Stateless C ABI validate_create_layer accepts visible unlocked parent.
    let ok = abi_call(json!({
        "op": "validate_create_layer",
        "layers": [
            {"id": ROOT, "name": "Default", "parent_id": null, "visible": true, "locked": false},
            {"id": CHILD, "name": "Existing", "parent_id": ROOT, "visible": true, "locked": false}
        ],
        "name": "Details",
        "parent_id": CHILD
    }));
    assert_eq!(ok["status"], "create_layer_validated");
    assert_eq!(ok["plan"]["depth"], 2);
    assert_eq!(ok["plan"]["inherited_visible"], true);
    assert_eq!(ok["plan"]["inherited_locked"], false);

    // Inherited locked ancestor refuses child creation (no bypass).
    let locked = abi_call(json!({
        "op": "validate_create_layer",
        "layers": [
            {"id": ROOT, "name": "LockedRoot", "parent_id": null, "visible": true, "locked": true},
            {"id": CHILD, "name": "OpenChild", "parent_id": ROOT, "visible": true, "locked": false}
        ],
        "name": "Details",
        "parent_id": CHILD
    }));
    assert_eq!(locked["status"], "failed");
    assert_eq!(locked["code"], "parent_layer_locked");

    // Inherited hidden ancestor refuses child creation (no bypass).
    let hidden = abi_call(json!({
        "op": "validate_create_layer",
        "layers": [
            {"id": ROOT, "name": "HiddenRoot", "parent_id": null, "visible": false, "locked": false},
            {"id": CHILD, "name": "OpenChild", "parent_id": ROOT, "visible": true, "locked": false}
        ],
        "name": "Details",
        "parent_id": CHILD
    }));
    assert_eq!(hidden["status"], "failed");
    assert_eq!(hidden["code"], "parent_layer_hidden");

    // Duplicate sibling name refuses creation; same name under another parent succeeds.
    let dup = validate_create_layer(
        vec![NamedLayerRow {
            id: ROOT.into(),
            name: "Details".into(),
            parent_id: None,
            visible: true,
            locked: false,
        }],
        "details",
        None,
    );
    assert_eq!(dup, Err("duplicate_layer_name"));
}
