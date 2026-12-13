use narwhal_automation::{
    catalog,
    clarified_parameters::{
        AllowlistedField, AnswerValue, AnswersRequest, ChoiceValue, ConstraintOp,
        CrossFieldConstraint, DraftTemplate, EnumChoice, FieldBinding, NumericBounds,
        ParameterSlot, SlotKind, Store, TemplateStep,
    },
    conversation::{Binding, Config, Conversation, Token},
    modeling::{Action, Batch, Context, Mode, Ticket},
    provider::{Provider, ToolCall, ToolResult},
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

fn binding_for(doc: &str) -> Binding {
    Binding {
        config: Config {
            provider_id: Provider::OpenaiCompatible,
            model: "fixture-clarify".into(),
            endpoint: "http://localhost/v1".into(),
            credential_env: "TEST_KEY".into(),
            allow_insecure_remote: false,
            include_selection: true,
        },
        document_context: doc.into(),
        allow_reads: true,
    }
}

fn modeling_context(doc: &str, units: &str) -> Context {
    Context {
        document_session: doc.into(),
        fingerprint: "a".repeat(64),
        units: units.into(),
        tolerance: 0.01,
        layer_available: true,
        command_idle: true,
        undo_ready: true,
        undo_top_serial: 0,
    }
}

fn tool_reply(name: &str, id: &str, args: &Value) -> String {
    json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string()
                    }
                }]
            }
        }]
    })
    .to_string()
}

fn vase_template(height_min: f64) -> DraftTemplate {
    DraftTemplate {
        template_id: "vase_profile".into(),
        label: "Clarified vase cylinder".into(),
        units: "Millimeters".into(),
        slots: vec![
            ParameterSlot {
                name: "radius".into(),
                prompt: "What base radius (in Millimeters) should the vase profile use?".into(),
                spec: SlotKind::Radius(NumericBounds {
                    min: Some(0.5),
                    max: Some(50.0),
                    exclusive_min: None,
                    exclusive_max: None,
                }),
            },
            ParameterSlot {
                name: "height".into(),
                prompt: "What extrude height (in Millimeters) should the vase use?".into(),
                spec: SlotKind::Length(NumericBounds {
                    min: Some(height_min),
                    max: Some(100.0),
                    exclusive_min: None,
                    exclusive_max: None,
                }),
            },
        ],
        bindings: vec![
            FieldBinding {
                step_id: "profile".into(),
                field: AllowlistedField::Radius,
                slot: "radius".into(),
            },
            FieldBinding {
                step_id: "body".into(),
                field: AllowlistedField::Distance,
                slot: "height".into(),
            },
        ],
        constraints: vec![],
        steps: vec![
            TemplateStep {
                id: "profile".into(),
                name: "VaseBaseCircle".into(),
                publish: false,
                replace: None,
                action: serde_json::from_value(json!({
                    "op": "circle",
                    "center": [0.0, 0.0, 0.0]
                }))
                .unwrap(),
            },
            TemplateStep {
                id: "body".into(),
                name: "VaseCylinder".into(),
                publish: true,
                replace: None,
                action: serde_json::from_value(json!({
                    "op": "extrude",
                    "source": "profile",
                    "direction": [0.0, 0.0, 1.0],
                    "solid": true
                }))
                .unwrap(),
            },
        ],
    }
}

fn solid_open_template() -> DraftTemplate {
    let mut tpl = vase_template(1.0);
    tpl.template_id = "vase_solid_or_open".into();
    tpl.slots.push(ParameterSlot {
        name: "closure".into(),
        prompt: "Should the extruded vase be solid (capped) or open?".into(),
        spec: SlotKind::Choice {
            choices: vec![
                EnumChoice {
                    name: "solid".into(),
                    value: ChoiceValue::Bool(true),
                },
                EnumChoice {
                    name: "open".into(),
                    value: ChoiceValue::Bool(false),
                },
            ],
        },
    });
    tpl.bindings.push(FieldBinding {
        step_id: "body".into(),
        field: AllowlistedField::Solid,
        slot: "closure".into(),
    });
    tpl.steps[1].action.remove("solid");
    tpl
}

#[test]
fn vase_template_radius_only_leaves_batch_absent_then_height_resolves_exact_batch() {
    let mut store = Store::default();
    let initial = store
        .upsert_template(vase_template(1.0), Some("Millimeters"))
        .unwrap();
    assert_eq!(initial.template_revision, 1);
    assert_eq!(initial.unresolved, vec!["radius", "height"]);
    assert!(!initial.resolved);
    assert!(initial.batch.is_none());
    assert!(!initial.authority_carried);
    assert!(!initial.approval_carried);
    assert!(!initial.published);
    assert_eq!(initial.undo_steps, 0);

    // Radius=2 only -> unresolved=[height], batch MUST remain absent.
    let mut partial_answers = BTreeMap::new();
    partial_answers.insert("radius".into(), AnswerValue::Number(2.0));
    let partial = store
        .apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: partial_answers,
            },
            Some("Millimeters"),
        )
        .unwrap();
    assert_eq!(partial.unresolved, vec!["height"]);
    assert!(!partial.resolved);
    assert!(
        partial.batch.is_none(),
        "missing height must never be filled from a guessed default"
    );
    assert!(!partial.authority_carried);
    assert!(!partial.published);
    assert_eq!(partial.undo_steps, 0);

    // Add height=5 -> exact circle radius 2 and extrude distance 5.
    let mut remaining_answers = BTreeMap::new();
    remaining_answers.insert("height".into(), AnswerValue::Number(5.0));
    let resolved = store
        .apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: remaining_answers,
            },
            Some("Millimeters"),
        )
        .unwrap();
    assert!(resolved.unresolved.is_empty());
    assert!(resolved.resolved);
    assert!(!resolved.authority_carried);
    assert!(!resolved.approval_carried);
    assert!(!resolved.published);
    assert_eq!(resolved.undo_steps, 0);

    let batch = resolved
        .batch
        .expect("resolved template must emit an ordinary Batch");
    batch.validate(0.01).unwrap();
    assert_eq!(batch.steps.len(), 2);
    assert_eq!(
        batch.steps[0].action,
        Action::Circle {
            center: [0.0, 0.0, 0.0],
            radius: 2.0,
        }
    );
    assert!(!batch.steps[0].publish);
    assert_eq!(
        batch.steps[1].action,
        Action::Extrude {
            source: "profile".into(),
            distance: 5.0,
            direction: [0.0, 0.0, 1.0],
            solid: true,
        }
    );
    assert!(batch.steps[1].publish);
}

#[test]
fn choice_solid_or_open_never_silently_defaults_to_solid() {
    let mut store = Store::default();
    let initial = store
        .upsert_template(solid_open_template(), Some("Millimeters"))
        .unwrap();
    assert_eq!(initial.unresolved, vec!["radius", "height", "closure"]);
    assert!(initial.batch.is_none());

    let mut dims = BTreeMap::new();
    dims.insert("radius".into(), AnswerValue::Number(2.0));
    dims.insert("height".into(), AnswerValue::Number(5.0));
    let missing_choice = store
        .apply_answers(
            AnswersRequest {
                template_id: "vase_solid_or_open".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: dims,
            },
            Some("Millimeters"),
        )
        .unwrap();
    assert_eq!(missing_choice.unresolved, vec!["closure"]);
    assert!(!missing_choice.resolved);
    assert!(
        missing_choice.batch.is_none(),
        "solid/open choice must not silently choose solid"
    );

    // Invalid choice name refuses without mutating state.
    let mut bad_choice = BTreeMap::new();
    bad_choice.insert("closure".into(), AnswerValue::Choice("hollow".into()));
    assert_eq!(
        store.apply_answers(
            AnswersRequest {
                template_id: "vase_solid_or_open".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: bad_choice,
            },
            Some("Millimeters"),
        ),
        Err("invalid_choice")
    );

    // Explicit "open" choice resolves solid=false.
    let mut open_choice = BTreeMap::new();
    open_choice.insert("closure".into(), AnswerValue::Choice("open".into()));
    let open_res = store
        .apply_answers(
            AnswersRequest {
                template_id: "vase_solid_or_open".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: open_choice,
            },
            Some("Millimeters"),
        )
        .unwrap();
    assert!(open_res.resolved);
    let open_batch = open_res.batch.unwrap();
    assert_eq!(
        open_batch.steps[1].action,
        Action::Extrude {
            source: "profile".into(),
            distance: 5.0,
            direction: [0.0, 0.0, 1.0],
            solid: false,
        }
    );

    // Explicit "solid" choice resolves solid=true.
    let mut solid_choice = BTreeMap::new();
    solid_choice.insert("closure".into(), AnswerValue::Choice("solid".into()));
    let solid_res = store
        .apply_answers(
            AnswersRequest {
                template_id: "vase_solid_or_open".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: solid_choice,
            },
            Some("Millimeters"),
        )
        .unwrap();
    assert_eq!(
        solid_res.batch.unwrap().steps[1].action,
        Action::Extrude {
            source: "profile".into(),
            distance: 5.0,
            direction: [0.0, 0.0, 1.0],
            solid: true,
        }
    );
}

#[test]
fn units_mismatch_string_numbers_unknown_slots_bounds_and_constraints_refuse() {
    let mut store = Store::default();
    assert_eq!(
        store.upsert_template(vase_template(1.0), Some("Inches")),
        Err("units_mismatch")
    );
    store
        .upsert_template(vase_template(1.0), Some("Millimeters"))
        .unwrap();

    // Units mismatch on answers refuses.
    let mut answers = BTreeMap::new();
    answers.insert("radius".into(), AnswerValue::Number(2.0));
    assert_eq!(
        store.apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 1,
                units: "Inches".into(),
                answers: answers.clone(),
            },
            Some("Millimeters"),
        ),
        Err("units_mismatch")
    );
    assert_eq!(
        store.apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers,
            },
            Some("Inches"),
        ),
        Err("units_mismatch")
    );

    // Natural-language / string numbers like radius="two" or "2mm" refuse.
    for bad in ["two", "2mm", "1+1", "2.0"] {
        let mut bad_map = BTreeMap::new();
        bad_map.insert("radius".into(), AnswerValue::Choice(bad.into()));
        assert_eq!(
            store.apply_answers(
                AnswersRequest {
                    template_id: "vase_profile".into(),
                    template_revision: 1,
                    units: "Millimeters".into(),
                    answers: bad_map,
                },
                Some("Millimeters"),
            ),
            Err("invalid_slot_value"),
            "string value {bad} must refuse"
        );
    }

    // Unknown slot refuses.
    let mut unknown = BTreeMap::new();
    unknown.insert("wall_thickness".into(), AnswerValue::Number(1.5));
    assert_eq!(
        store.apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: unknown,
            },
            Some("Millimeters"),
        ),
        Err("unknown_slot")
    );

    // Range violation refuses.
    let mut out_of_range = BTreeMap::new();
    out_of_range.insert("radius".into(), AnswerValue::Number(0.1));
    assert_eq!(
        store.apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: out_of_range,
            },
            Some("Millimeters"),
        ),
        Err("range_violation")
    );

    // Cross-field constraint: height >= 2 * radius.
    let mut constrained = vase_template(1.0);
    constrained.template_id = "vase_ratio".into();
    constrained.constraints.push(CrossFieldConstraint {
        left: "height".into(),
        op: ConstraintOp::Ge,
        right: "radius".into(),
        scale: 2.0,
        offset: 0.0,
        reason: "height must be at least twice radius".into(),
    });
    store
        .upsert_template(constrained, Some("Millimeters"))
        .unwrap();
    let mut bad_ratio = BTreeMap::new();
    bad_ratio.insert("radius".into(), AnswerValue::Number(5.0));
    bad_ratio.insert("height".into(), AnswerValue::Number(8.0));
    assert_eq!(
        store.apply_answers(
            AnswersRequest {
                template_id: "vase_ratio".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: bad_ratio,
            },
            Some("Millimeters"),
        ),
        Err("constraint_violation")
    );
    let mut good_ratio = BTreeMap::new();
    good_ratio.insert("radius".into(), AnswerValue::Number(5.0));
    good_ratio.insert("height".into(), AnswerValue::Number(10.0));
    let ok_ratio = store
        .apply_answers(
            AnswersRequest {
                template_id: "vase_ratio".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: good_ratio,
            },
            Some("Millimeters"),
        )
        .unwrap();
    assert!(ok_ratio.resolved);
    assert!(ok_ratio.batch.is_some());

    // Strict schema checks: no unknown "default" field, no >16 slots, no non-allowlisted fields,
    // no bound field hardcoded in step.action.
    let raw_with_default = json!({
        "template_id": "bad_default",
        "label": "Bad",
        "units": "Millimeters",
        "slots": [{
            "name": "radius",
            "prompt": "Radius?",
            "default": 5.0,
            "spec": {"kind": "radius", "min": 1.0, "max": 10.0}
        }],
        "bindings": [{"step_id": "c", "field": "radius", "slot": "radius"}],
        "steps": [{
            "id": "c", "name": "C", "publish": true, "replace": null,
            "action": {"op": "circle", "center": [0, 0, 0]}
        }]
    });
    assert!(serde_json::from_value::<DraftTemplate>(raw_with_default).is_err());

    let raw_disallowed_field = json!({
        "template_id": "bad_field",
        "label": "Bad",
        "units": "Millimeters",
        "slots": [{
            "name": "src",
            "prompt": "Source?",
            "spec": {"kind": "length", "min": 1.0, "max": 10.0}
        }],
        "bindings": [{"step_id": "c", "field": "source", "slot": "src"}],
        "steps": [{
            "id": "c", "name": "C", "publish": true, "replace": null,
            "action": {"op": "circle", "center": [0, 0, 0], "radius": 2.0}
        }]
    });
    assert!(serde_json::from_value::<DraftTemplate>(raw_disallowed_field).is_err());

    let mut hardcoded_bound = vase_template(1.0);
    hardcoded_bound.template_id = "bad_hardcoded".into();
    hardcoded_bound.steps[0]
        .action
        .insert("radius".into(), json!(2.0));
    assert_eq!(
        hardcoded_bound.validate(),
        Err("bound_field_must_be_absent")
    );

    // > 16 slots refuses.
    let mut too_many = DraftTemplate {
        template_id: "too_many".into(),
        label: "Too many slots".into(),
        units: "Millimeters".into(),
        slots: vec![],
        bindings: vec![],
        constraints: vec![],
        steps: vec![],
    };
    for i in 0..17 {
        let slot_name = format!("r{i}");
        let step_id = format!("c{i}");
        too_many.slots.push(ParameterSlot {
            name: slot_name.clone(),
            prompt: format!("Radius {i}?"),
            spec: SlotKind::Radius(NumericBounds {
                min: Some(1.0),
                max: Some(10.0),
                ..Default::default()
            }),
        });
        too_many.bindings.push(FieldBinding {
            step_id: step_id.clone(),
            field: AllowlistedField::Radius,
            slot: slot_name,
        });
        too_many.steps.push(TemplateStep {
            id: step_id,
            name: format!("Circle{i}"),
            publish: true,
            replace: None,
            action: serde_json::from_value(json!({"op": "circle", "center": [0.0, 0.0, 0.0]}))
                .unwrap(),
        });
    }
    assert_eq!(too_many.validate(), Err("invalid_parameter_template"));
}

#[test]
fn changing_height_constraint_min_1_to_6_invalidates_old_height_5_by_revision() {
    let mut store = Store::default();
    store
        .upsert_template(vase_template(1.0), Some("Millimeters"))
        .unwrap();

    let mut full = BTreeMap::new();
    full.insert("radius".into(), AnswerValue::Number(2.0));
    full.insert("height".into(), AnswerValue::Number(5.0));
    let r1 = store
        .apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: full,
            },
            Some("Millimeters"),
        )
        .unwrap();
    assert!(r1.resolved);
    assert!(r1.batch.is_some());

    // Update template: height constraint min 1 -> 6.
    let updated = store
        .upsert_template(vase_template(6.0), Some("Millimeters"))
        .unwrap();
    assert_eq!(updated.template_revision, 2);
    assert_eq!(updated.invalidated_slots, vec!["height"]);
    assert_eq!(updated.unresolved, vec!["height"]);
    assert_eq!(
        updated.answered.get("radius"),
        Some(&AnswerValue::Number(2.0))
    );
    assert!(!updated.answered.contains_key("height"));
    assert!(!updated.resolved);
    assert!(updated.batch.is_none());

    // Stale revision 1 answer refuses.
    let mut stale = BTreeMap::new();
    stale.insert("height".into(), AnswerValue::Number(6.0));
    assert_eq!(
        store.apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: stale.clone(),
            },
            Some("Millimeters"),
        ),
        Err("stale_template_revision")
    );

    // Old height=5 at revision 2 refuses range_violation.
    let mut still_five = BTreeMap::new();
    still_five.insert("height".into(), AnswerValue::Number(5.0));
    assert_eq!(
        store.apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 2,
                units: "Millimeters".into(),
                answers: still_five,
            },
            Some("Millimeters"),
        ),
        Err("range_violation")
    );

    // New height=6 at revision 2 resolves cleanly with preserved radius=2.
    let r2 = store
        .apply_answers(
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 2,
                units: "Millimeters".into(),
                answers: stale,
            },
            Some("Millimeters"),
        )
        .unwrap();
    assert!(r2.resolved);
    let batch = r2.batch.unwrap();
    assert_eq!(
        batch.steps[0].action,
        Action::Circle {
            center: [0.0, 0.0, 0.0],
            radius: 2.0,
        }
    );
    assert_eq!(
        batch.steps[1].action,
        Action::Extrude {
            source: "profile".into(),
            distance: 6.0,
            direction: [0.0, 0.0, 1.0],
            solid: true,
        }
    );
}

#[test]
fn fake_provider_interaction_asks_questions_resolves_and_stages_20pi_cylinder_with_one_undo() {
    let doc = "00000000000000000000000000000001";
    let b = binding_for(doc);
    let mut conv = Conversation::new(1, b.clone()).unwrap();
    conv.modeling_mode(Mode::Review).unwrap();

    // Turn 1: Provider authors vase template with unresolved radius and height.
    let ready1 = conv
        .begin(
            b.clone(),
            Some("Create a cylindrical vase profile".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let tok1: Token = serde_json::from_value(ready1["token"].clone()).unwrap();
    let tpl_args = serde_json::to_value(vase_template(1.0)).unwrap();
    let raw1 = tool_reply("narwhal_parameter_template", "call_tpl", &tpl_args);
    assert_eq!(
        conv.complete(tok1.clone(), b.clone(), Some(raw1), None)["status"],
        "tool_calls"
    );
    let plan1 = conv.resolve_call(&tok1, b.clone(), "call_tpl").unwrap();
    assert_eq!(plan1["kind"], "clarified_parameter_template");
    let out1 = conv
        .clarified_parameter_template(
            tok1.clone(),
            b.clone(),
            "call_tpl".into(),
            Some("Millimeters".into()),
        )
        .unwrap();
    assert_eq!(out1["unresolved"], json!(["radius", "height"]));
    assert_eq!(out1["batch"], Value::Null);
    assert_eq!(out1["published"], false);
    assert_eq!(out1["undo_steps"], 0);
    conv.results(
        tok1,
        b.clone(),
        vec![ToolResult {
            call_id: "call_tpl".into(),
            output: out1,
            is_error: false,
        }],
    )
    .unwrap();

    // Turn 2: User answers radius=2 only -> still asks for height, batch absent.
    let ready2 = conv
        .begin(b.clone(), None, Value::Null, 30_000, 4096)
        .unwrap();
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    let ans_r = json!({
        "template_id": "vase_profile",
        "template_revision": 1,
        "units": "Millimeters",
        "answers": {"radius": 2.0}
    });
    let raw2 = tool_reply("narwhal_parameter_answers", "call_r", &ans_r);
    assert_eq!(
        conv.complete(tok2.clone(), b.clone(), Some(raw2), None)["status"],
        "tool_calls"
    );
    let out2 = conv
        .clarified_parameter_answers(
            tok2.clone(),
            b.clone(),
            "call_r".into(),
            Some("Millimeters".into()),
        )
        .unwrap();
    assert_eq!(out2["unresolved"], json!(["height"]));
    assert_eq!(out2["batch"], Value::Null);
    conv.results(
        tok2,
        b.clone(),
        vec![ToolResult {
            call_id: "call_r".into(),
            output: out2,
            is_error: false,
        }],
    )
    .unwrap();

    // Turn 3: User answers height=5 -> produces ordinary Batch.
    let ready3 = conv
        .begin(b.clone(), None, Value::Null, 30_000, 4096)
        .unwrap();
    let tok3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let ans_h = json!({
        "template_id": "vase_profile",
        "template_revision": 1,
        "units": "Millimeters",
        "answers": {"height": 5.0}
    });
    let raw3 = tool_reply("narwhal_parameter_answers", "call_h", &ans_h);
    assert_eq!(
        conv.complete(tok3.clone(), b.clone(), Some(raw3), None)["status"],
        "tool_calls"
    );
    let out3 = conv
        .clarified_parameter_answers(
            tok3.clone(),
            b.clone(),
            "call_h".into(),
            Some("Millimeters".into()),
        )
        .unwrap();
    assert_eq!(out3["resolved"], true);
    assert_eq!(out3["authority_carried"], false);
    assert_eq!(out3["approval_carried"], false);
    let resolved_batch: Batch = serde_json::from_value(out3["batch"].clone()).unwrap();
    conv.results(
        tok3,
        b.clone(),
        vec![ToolResult {
            call_id: "call_h".into(),
            output: out3,
            is_error: false,
        }],
    )
    .unwrap();

    // Turn 4: Provider stages the resolved Batch through ordinary narwhal_model Gate.
    let ready4 = conv
        .begin(b.clone(), None, Value::Null, 30_000, 4096)
        .unwrap();
    let tok4: Token = serde_json::from_value(ready4["token"].clone()).unwrap();
    let batch_val = serde_json::to_value(&resolved_batch).unwrap();
    let raw4 = tool_reply("narwhal_model", "call_model", &batch_val);
    assert_eq!(
        conv.complete(tok4.clone(), b.clone(), Some(raw4), None)["status"],
        "tool_calls"
    );
    let ctx = modeling_context(doc, "Millimeters");
    let staged = conv
        .stage_modeling(tok4.clone(), b.clone(), "call_model".into(), ctx.clone())
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    conv.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
        .unwrap();
    conv.consume_modeling(ticket.clone(), b.clone(), ctx.clone())
        .unwrap();

    let expected_volume = 20.0 * std::f64::consts::PI;
    let publication_output = json!({
        "applied": true,
        "undo_serial": 1,
        "objects": [{
            "step": "body",
            "object_id": "00000000-0000-0000-0000-000000000099",
            "name": "VaseCylinder",
            "valid": true,
            "solid": true,
            "kind": "solid",
            "closed": true,
            "airtight": true,
            "proxy_solid": true,
            "volume": expected_volume,
            "face_types": {"PLANE": 2, "CYLINDER": 1},
            "face_count": 3,
            "bounds": [[-2.0, -2.0, 0.0], [2.0, 2.0, 5.0]]
        }]
    });
    conv.modeling_publication(ticket.clone(), b.clone(), publication_output, false)
        .unwrap();
    let receipt = conv.modeling_result(ticket).unwrap();
    let result = &receipt["result"];
    assert_eq!(result["is_error"], false);
    assert_eq!(result["output"]["applied"], true);
    assert_eq!(result["output"]["undo_serial"], 1);
    let cyl = &result["output"]["objects"][0];
    assert!((cyl["volume"].as_f64().unwrap() - 20.0 * std::f64::consts::PI).abs() < 1e-9);
    assert_eq!(cyl["face_count"], 3);
    assert_eq!(cyl["face_types"]["PLANE"], 2);
    assert_eq!(cyl["face_types"]["CYLINDER"], 1);
}

#[test]
fn lifecycle_controls_stale_rebind_cancel_replay_and_metadata_only_refusal() {
    let doc1 = "00000000000000000000000000000001";
    let doc2 = "00000000000000000000000000000002";
    let b1 = binding_for(doc1);
    let b2 = binding_for(doc2);

    // 1. Metadata-only reader refuses clarified parameter MCP tools; opted-in modeling validates them.
    let tpl_args: Map<String, Value> = serde_json::from_value(json!({
        "request_id": "req-1",
        "template": vase_template(1.0)
    }))
    .unwrap();
    assert_eq!(
        catalog::validate_read("narwhal.parameter_template", &tpl_args),
        Err("tool_not_allowed")
    );
    assert_eq!(
        catalog::validate_read("narwhal.parameter_answers", &Map::new()),
        Err("tool_not_allowed")
    );
    assert!(
        narwhal_automation::modeling::validate_mcp("narwhal.parameter_template", &tpl_args).is_ok()
    );
    assert!(
        catalog::validate(&ToolCall {
            id: "c1".into(),
            name: "narwhal_parameter_template".into(),
            arguments: serde_json::to_value(vase_template(1.0))
                .unwrap()
                .as_object()
                .unwrap()
                .clone(),
        })
        .is_ok()
    );

    // 2. Duplicate/replayed MCP request_id is idempotent (no revision bump), conflicting payload refuses.
    let mut conv = Conversation::new(2, b1.clone()).unwrap();
    let first = conv
        .external_parameter_template(
            b1.clone(),
            "req-1".into(),
            vase_template(1.0),
            Some("Millimeters".into()),
        )
        .unwrap();
    assert_eq!(first["template_revision"], 1);
    let replay = conv
        .external_parameter_template(
            b1.clone(),
            "req-1".into(),
            vase_template(1.0),
            Some("Millimeters".into()),
        )
        .unwrap();
    assert_eq!(
        replay, first,
        "identical replay must add zero second effects"
    );
    assert_eq!(
        conv.external_parameter_template(
            b1.clone(),
            "req-1".into(),
            vase_template(2.0),
            Some("Millimeters".into()),
        ),
        Err("duplicate_request_id")
    );

    // 3. Stale document context (D at R1 -> R2) refuses with "stale" and clears stored templates.
    assert_eq!(
        conv.external_parameter_template(
            b2.clone(),
            "req-2".into(),
            vase_template(1.0),
            Some("Millimeters".into()),
        ),
        Err("stale")
    );
    // After rebind to b2, old template from doc1 is gone.
    assert_eq!(
        conv.external_parameter_answers(
            b2.clone(),
            "req-3".into(),
            AnswersRequest {
                template_id: "vase_profile".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers: BTreeMap::new(),
            },
            Some("Millimeters".into()),
        ),
        Err("unknown_template")
    );

    // 4. Replaced session rejects old completions; cancel prevents publishing queued operations.
    let ready = conv
        .begin(b2.clone(), Some("draft".into()), Value::Null, 30_000, 4096)
        .unwrap();
    let old_token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    conv.rebind(b1.clone()).unwrap();
    let raw = tool_reply(
        "narwhal_parameter_template",
        "call_old",
        &serde_json::to_value(vase_template(1.0)).unwrap(),
    );
    assert_eq!(
        conv.complete(old_token, b2, Some(raw), None)["status"],
        "stale"
    );

    let ready_cancel = conv
        .begin(
            b1.clone(),
            Some("cancel me".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let tok_cancel: Token = serde_json::from_value(ready_cancel["token"].clone()).unwrap();
    let cancelled = conv.cancel();
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(
        conv.clarified_parameter_template(
            tok_cancel,
            b1,
            "call_old".into(),
            Some("Millimeters".into()),
        ),
        Err("no_pending_tools")
    );
}

#[test]
fn angle_box_and_boolean_kind_slots_resolve_and_partial_publication_failure_is_honest() {
    let mut store = Store::default();
    let tpl = DraftTemplate {
        template_id: "bracket_and_cut".into(),
        label: "Parametric bracket".into(),
        units: "Millimeters".into(),
        slots: vec![
            ParameterSlot {
                name: "width".into(),
                prompt: "Bracket X width?".into(),
                spec: SlotKind::Length(NumericBounds {
                    min: Some(1.0),
                    max: Some(100.0),
                    ..Default::default()
                }),
            },
            ParameterSlot {
                name: "angle".into(),
                prompt: "Rotation angle in degrees?".into(),
                spec: SlotKind::Angle(NumericBounds {
                    min: Some(-180.0),
                    max: Some(180.0),
                    ..Default::default()
                }),
            },
            ParameterSlot {
                name: "bool_op".into(),
                prompt: "Combine via union or difference?".into(),
                spec: SlotKind::Choice {
                    choices: vec![
                        EnumChoice {
                            name: "union".into(),
                            value: ChoiceValue::BooleanKind(
                                narwhal_automation::modeling::BooleanKind::Union,
                            ),
                        },
                        EnumChoice {
                            name: "difference".into(),
                            value: ChoiceValue::BooleanKind(
                                narwhal_automation::modeling::BooleanKind::Difference,
                            ),
                        },
                    ],
                },
            },
        ],
        bindings: vec![
            FieldBinding {
                step_id: "base".into(),
                field: AllowlistedField::SizeX,
                slot: "width".into(),
            },
            FieldBinding {
                step_id: "rot".into(),
                field: AllowlistedField::RotationDegrees,
                slot: "angle".into(),
            },
            FieldBinding {
                step_id: "merged".into(),
                field: AllowlistedField::Kind,
                slot: "bool_op".into(),
            },
        ],
        constraints: vec![],
        steps: vec![
            TemplateStep {
                id: "base".into(),
                name: "BaseBox".into(),
                publish: false,
                replace: None,
                action: serde_json::from_value(json!({
                    "op": "box",
                    "origin": [0.0, 0.0, 0.0],
                    "size": [null, 10.0, 5.0]
                }))
                .unwrap(),
            },
            TemplateStep {
                id: "rot".into(),
                name: "RotatedBase".into(),
                publish: false,
                replace: None,
                action: serde_json::from_value(json!({
                    "op": "transform",
                    "source": "base",
                    "translation": [0.0, 0.0, 0.0],
                    "scale": [1.0, 1.0, 1.0],
                    "center": [0.0, 0.0, 0.0],
                    "axis": [0.0, 0.0, 1.0]
                }))
                .unwrap(),
            },
            TemplateStep {
                id: "cutter".into(),
                name: "Cutter".into(),
                publish: false,
                replace: None,
                action: serde_json::from_value(json!({
                    "op": "cylinder",
                    "center": [5.0, 5.0, 0.0],
                    "radius": 2.0,
                    "height": 5.0
                }))
                .unwrap(),
            },
            TemplateStep {
                id: "merged".into(),
                name: "BracketResult".into(),
                publish: true,
                replace: None,
                action: serde_json::from_value(json!({
                    "op": "boolean",
                    "left": "rot",
                    "right": "cutter"
                }))
                .unwrap(),
            },
        ],
    };

    let init = store.upsert_template(tpl, Some("Millimeters")).unwrap();
    assert_eq!(init.unresolved, vec!["width", "angle", "bool_op"]);
    assert!(init.batch.is_none());

    let mut answers = BTreeMap::new();
    answers.insert("width".into(), AnswerValue::Number(20.0));
    answers.insert("angle".into(), AnswerValue::Number(45.0));
    answers.insert("bool_op".into(), AnswerValue::Choice("difference".into()));
    let res = store
        .apply_answers(
            AnswersRequest {
                template_id: "bracket_and_cut".into(),
                template_revision: 1,
                units: "Millimeters".into(),
                answers,
            },
            Some("Millimeters"),
        )
        .unwrap();
    assert!(res.resolved);
    let batch = res.batch.unwrap();
    batch.validate(0.01).unwrap();
    assert_eq!(
        batch.steps[0].action,
        Action::Box {
            origin: [0.0, 0.0, 0.0],
            size: [20.0, 10.0, 5.0],
        }
    );
    assert_eq!(
        batch.steps[3].action,
        Action::Boolean {
            left: "rot".into(),
            right: "cutter".into(),
            kind: narwhal_automation::modeling::BooleanKind::Difference,
        }
    );

    // Partial publication failure reports honest failure / unconfirmed rollback without claiming success.
    let doc = "00000000000000000000000000000003";
    let b = binding_for(doc);
    let mut conv = Conversation::new(3, b.clone()).unwrap();
    conv.modeling_mode(Mode::Review).unwrap();
    let ready = conv
        .begin(
            b.clone(),
            Some("Run bracket".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let tok: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let raw = tool_reply(
        "narwhal_model",
        "call_fail",
        &serde_json::to_value(&batch).unwrap(),
    );
    assert_eq!(
        conv.complete(tok.clone(), b.clone(), Some(raw), None)["status"],
        "tool_calls"
    );
    let ctx = modeling_context(doc, "Millimeters");
    let staged = conv
        .stage_modeling(tok, b.clone(), "call_fail".into(), ctx.clone())
        .unwrap();
    let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
    conv.decide_modeling(ticket.clone(), b.clone(), ctx.clone(), true)
        .unwrap();
    conv.consume_modeling(ticket.clone(), b.clone(), ctx)
        .unwrap();
    conv.modeling_publication(
        ticket.clone(),
        b,
        json!({
            "applied": false,
            "code": "partial_publication_rollback_unconfirmed",
            "rollback_confirmed": false
        }),
        true,
    )
    .unwrap();
    let failed = conv.modeling_result(ticket).unwrap();
    assert_eq!(failed["result"]["is_error"], true);
    assert_eq!(failed["result"]["output"]["applied"], Value::Null);
    assert_eq!(
        failed["result"]["output"]["rollback_state"],
        "rollback_unconfirmed"
    );
    assert_eq!(failed["result"]["output"]["retry_safe"], false);
    assert_eq!(
        failed["result"]["output"]["code"],
        "partial_publication_rollback_unconfirmed"
    );
    assert_eq!(failed["result"]["output"]["rollback_confirmed"], false);
}

#[test]
fn invalid_parameter_tool_call_returns_recoverable_error_and_preserves_history() {
    let doc = "00000000000000000000000000000004";
    let b = binding_for(doc);
    let mut conv = Conversation::new(4, b.clone()).unwrap();

    // Establish conversation with a valid template call first.
    let ready1 = conv
        .begin(
            b.clone(),
            Some("Start vase".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let tok1: Token = serde_json::from_value(ready1["token"].clone()).unwrap();
    let raw1 = tool_reply(
        "narwhal_parameter_template",
        "call_ok",
        &serde_json::to_value(vase_template(1.0)).unwrap(),
    );
    assert_eq!(
        conv.complete(tok1.clone(), b.clone(), Some(raw1), None)["status"],
        "tool_calls"
    );
    let out1 = conv
        .clarified_parameter_template(
            tok1.clone(),
            b.clone(),
            "call_ok".into(),
            Some("Millimeters".into()),
        )
        .unwrap();
    conv.results(
        tok1,
        b.clone(),
        vec![ToolResult {
            call_id: "call_ok".into(),
            output: out1,
            is_error: false,
        }],
    )
    .unwrap();

    // Now provider sends an invalid empty narwhal_parameter_template call.
    // It must return a recoverable correlated tool error, not erase history.
    let ready2 = conv
        .begin(b.clone(), None, Value::Null, 30_000, 4096)
        .unwrap();
    let tok2: Token = serde_json::from_value(ready2["token"].clone()).unwrap();
    let raw_bad = tool_reply("narwhal_parameter_template", "call_bad", &json!({}));
    assert_eq!(
        conv.complete(tok2.clone(), b.clone(), Some(raw_bad), None)["status"],
        "tool_calls"
    );
    let resolved_err = conv.resolve_call(&tok2, b.clone(), "call_bad").unwrap();
    assert_eq!(resolved_err["kind"], "result");
    assert_eq!(resolved_err["is_error"], true);
    assert_eq!(resolved_err["output"]["code"], "invalid_parameter_template");
    assert_eq!(resolved_err["output"]["applied"], false);

    // Submit the recoverable error and verify history & stored template are still intact.
    conv.results(
        tok2,
        b.clone(),
        vec![ToolResult {
            call_id: "call_bad".into(),
            output: resolved_err["output"].clone(),
            is_error: true,
        }],
    )
    .unwrap();
    let ready3 = conv
        .begin(b.clone(), None, Value::Null, 30_000, 4096)
        .unwrap();
    let tok3: Token = serde_json::from_value(ready3["token"].clone()).unwrap();
    let ans_raw = tool_reply(
        "narwhal_parameter_answers",
        "call_recover",
        &json!({
            "template_id": "vase_profile",
            "template_revision": 1,
            "units": "Millimeters",
            "answers": {"radius": 2.0, "height": 5.0}
        }),
    );
    assert_eq!(
        conv.complete(tok3.clone(), b.clone(), Some(ans_raw), None)["status"],
        "tool_calls"
    );
    let recovered = conv
        .clarified_parameter_answers(tok3, b, "call_recover".into(), Some("Millimeters".into()))
        .unwrap();
    assert_eq!(recovered["resolved"], true);
    assert!(recovered["batch"].is_object());
}

#[test]
fn external_parameters_require_reads_and_revocation_clears_the_draft() {
    let b = binding_for("00000000000000000000000000000001");
    let mut denied = b.clone();
    denied.allow_reads = false;
    let mut conv = Conversation::new(90, denied.clone()).unwrap();
    let answers = AnswersRequest {
        template_id: "vase_profile".into(),
        template_revision: 1,
        units: "Millimeters".into(),
        answers: BTreeMap::new(),
    };
    assert_eq!(
        conv.external_parameter_template(
            denied.clone(),
            "denied".into(),
            vase_template(1.0),
            Some("Millimeters".into())
        ),
        Err("tools_not_authorized")
    );
    assert_eq!(
        conv.external_parameter_answers(
            denied.clone(),
            "denied-answers".into(),
            answers.clone(),
            Some("Millimeters".into())
        ),
        Err("tools_not_authorized")
    );
    conv.rebind(b.clone()).unwrap();
    assert_eq!(
        conv.external_parameter_answers(
            b.clone(),
            "not-stored".into(),
            answers.clone(),
            Some("Millimeters".into())
        ),
        Err("unknown_template")
    );
    conv.external_parameter_template(
        b.clone(),
        "allowed".into(),
        vase_template(1.0),
        Some("Millimeters".into()),
    )
    .unwrap();
    assert_eq!(
        conv.external_parameter_answers(
            denied.clone(),
            "revoke".into(),
            answers.clone(),
            Some("Millimeters".into())
        ),
        Err("stale")
    );
    assert_eq!(
        conv.external_parameter_answers(
            denied,
            "still-denied".into(),
            answers.clone(),
            Some("Millimeters".into())
        ),
        Err("tools_not_authorized")
    );
    conv.rebind(b.clone()).unwrap();
    assert_eq!(
        conv.external_parameter_answers(
            b,
            "after-regrant".into(),
            answers,
            Some("Millimeters".into())
        ),
        Err("unknown_template")
    );
}

#[test]
fn cancel_invalidates_external_parameter_templates_and_replay_cache() {
    let b = binding_for("00000000000000000000000000000001");
    let mut conv = Conversation::new(91, b.clone()).unwrap();
    conv.external_parameter_template(
        b.clone(),
        "before-cancel".into(),
        vase_template(1.0),
        Some("Millimeters".into()),
    )
    .unwrap();
    assert_eq!(conv.cancel()["status"], "cancelled");
    let answers = AnswersRequest {
        template_id: "vase_profile".into(),
        template_revision: 1,
        units: "Millimeters".into(),
        answers: BTreeMap::new(),
    };
    assert_eq!(
        conv.external_parameter_answers(
            b.clone(),
            "after-cancel".into(),
            answers,
            Some("Millimeters".into())
        ),
        Err("unknown_template")
    );
    let mut replacement = vase_template(6.0);
    replacement.label = "Fresh generation".into();
    let fresh = conv
        .external_parameter_template(
            b,
            "before-cancel".into(),
            replacement,
            Some("Millimeters".into()),
        )
        .unwrap();
    assert_eq!(fresh["template_revision"], 1);
}

#[test]
fn document_units_and_current_revision_are_required_even_for_cached_resolutions() {
    use narwhal_automation::clarified_parameters::{
        ExternalAnswersRequest, ExternalTemplateRequest,
    };
    let mut store = Store::default();
    let template = vase_template(1.0);
    assert_eq!(
        store.upsert_template(template.clone(), None).unwrap_err(),
        "document_units_unavailable"
    );
    let request = ExternalTemplateRequest {
        request_id: "template-replay".into(),
        template: template.clone(),
    };
    store
        .external_template(request.clone(), Some("Millimeters"))
        .unwrap();
    assert_eq!(
        store.external_template(request.clone(), None).unwrap_err(),
        "document_units_unavailable"
    );
    assert_eq!(
        store
            .external_template(request.clone(), Some("Inches"))
            .unwrap_err(),
        "units_mismatch"
    );
    let answers = AnswersRequest {
        template_id: "vase_profile".into(),
        template_revision: 1,
        units: "Millimeters".into(),
        answers: BTreeMap::from([
            ("radius".into(), AnswerValue::Number(2.0)),
            ("height".into(), AnswerValue::Number(5.0)),
        ]),
    };
    assert_eq!(
        store.apply_answers(answers.clone(), None).unwrap_err(),
        "document_units_unavailable"
    );
    let answer_request = ExternalAnswersRequest {
        request_id: "answers-replay".into(),
        answers,
    };
    assert_eq!(
        store
            .external_answers(answer_request.clone(), Some("Millimeters"))
            .unwrap()["resolved"],
        true
    );
    assert_eq!(
        store
            .external_answers(answer_request.clone(), None)
            .unwrap_err(),
        "document_units_unavailable"
    );
    assert_eq!(
        store
            .external_answers(answer_request.clone(), Some("Inches"))
            .unwrap_err(),
        "units_mismatch"
    );
    store
        .upsert_template(vase_template(6.0), Some("Millimeters"))
        .unwrap();
    assert_eq!(
        store
            .external_answers(answer_request, Some("Millimeters"))
            .unwrap_err(),
        "stale_template_revision"
    );
    assert_eq!(
        store
            .external_template(request, Some("Millimeters"))
            .unwrap_err(),
        "stale_template_revision"
    );
}
