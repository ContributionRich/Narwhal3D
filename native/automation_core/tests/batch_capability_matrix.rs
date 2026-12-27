//! Independent integration matrix of current `narwhal_model` batch action
//! discriminators, current agent tool discovery/inventories, and strict
//! separation from legacy proposal-only or disabled primitive routes.
//!
//! Public crate API only; no production capability activation, host, or mocks.

use narwhal_automation::actions::{self, ActionGate, CircleArgs, Preconditions};
use narwhal_automation::box_action::BoxArgs;
use narwhal_automation::catalog;
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::modeling::{
    self, Action, Batch, BooleanKind, Context, Gate, Mode, Step, Ticket,
};
use narwhal_automation::plan::{
    self, Cap, Expected, InputRef, Intent, LoftStyle, OutputKind, Plan, Predicate, ScopeRequirement,
};
use narwhal_automation::primitives;
use narwhal_automation::provider::{Provider, ToolCall};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

const UUID_A: &str = "00000000-0000-0000-0000-000000000001";
const UUID_B: &str = "00000000-0000-0000-0000-000000000002";

/// Independent list of every current `modeling::Action` discriminator.
const EXPECTED_BATCH_ACTIONS: [&str; 37] = [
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
];

/// Exhaustive discriminator match with NO wildcard arm: any new `Action`
/// variant causes a compile error here until covered by the matrix.
fn action_discriminator(action: &Action) -> &'static str {
    match action {
        Action::Undo {} => "undo",
        Action::UndoTo { .. } => "undo_to",
        Action::Point { .. } => "point",
        Action::Circle { .. } => "circle",
        Action::Curve { .. } => "curve",
        Action::Nurbs { .. } => "nurbs",
        Action::NurbsSurface { .. } => "nurbs_surface",
        Action::Box { .. } => "box",
        Action::Sphere { .. } => "sphere",
        Action::Cylinder { .. } => "cylinder",
        Action::Cone { .. } => "cone",
        Action::Transform { .. } => "transform",
        Action::Mirror { .. } => "mirror",
        Action::Array { .. } => "array",
        Action::Revolve { .. } => "revolve",
        Action::Pipe { .. } => "pipe",
        Action::Extrude { .. } => "extrude",
        Action::Boolean { .. } => "boolean",
        Action::Loft { .. } => "loft",
        Action::Join { .. } => "join",
        Action::Cap { .. } => "cap",
        Action::Bevel { .. } => "bevel",
        Action::Thickness { .. } => "thickness",
        Action::Outline { .. } => "outline",
        Action::InsertBlock { .. } => "insert_block",
        Action::CreateBlock { .. } => "create_block",
        Action::DocumentSettings { .. } => "document_settings",
        Action::OffsetCurve { .. } => "offset_curve",
        Action::SplitCurve { .. } => "split_curve",
        Action::TrimCurve { .. } => "trim_curve",
        Action::Attributes { .. } => "attributes",
        Action::CreateLayer { .. } => "create_layer",
        Action::UpdateLayer { .. } => "update_layer",
        Action::CreateGroup { .. } => "create_group",
        Action::Command { .. } => "command",
        Action::UpdateGroup { .. } => "update_group",
        Action::Ungroup { .. } => "ungroup",
    }
}

fn sample_actions() -> Vec<Action> {
    vec![
        Action::Undo {},
        Action::UndoTo { step_id: 3 },
        Action::Point {
            point: [1.0, 2.0, 3.0],
        },
        Action::Circle {
            center: [0.0, 0.0, 0.0],
            radius: 5.0,
        },
        Action::Curve {
            points: vec![
                [0.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [2.0, 1.0, 0.0],
                [3.0, 0.0, 0.0],
            ],
            closed: false,
        },
        Action::Nurbs {
            degree: 3,
            points: vec![
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 2.0, 0.0, 1.0],
                [3.0, 2.0, 0.0, 1.0],
                [4.0, 0.0, 0.0, 1.0],
            ],
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            closed: false,
        },
        Action::NurbsSurface {
            degree_u: 2,
            degree_v: 1,
            points: vec![
                vec![[1.0, 0.0, 0.0, 1.0], [1.0, 0.0, 3.0, 1.0]],
                vec![[1.0, 1.0, 0.0, 1.0], [1.0, 1.0, 3.0, 1.0]],
                vec![[0.0, 1.0, 0.0, 1.0], [0.0, 1.0, 3.0, 1.0]],
            ],
            knots_u: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
        },
        Action::Box {
            origin: [0.0, 0.0, 0.0],
            size: [4.0, 8.0, 12.0],
        },
        Action::Sphere {
            center: [0.0, 0.0, 0.0],
            radius: 5.0,
        },
        Action::Cylinder {
            center: [0.0, 0.0, 0.0],
            radius: 5.0,
            height: 10.0,
        },
        Action::Cone {
            center: [0.0, 0.0, 0.0],
            radius: 5.0,
            height: 10.0,
        },
        Action::Transform {
            source: UUID_A.into(),
            translation: [1.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            center: [0.0, 0.0, 0.0],
            rotation_degrees: 45.0,
            axis: [0.0, 0.0, 1.0],
        },
        Action::Mirror {
            source: UUID_A.into(),
            origin: [0.0, 0.0, 0.0],
            normal: [1.0, 0.0, 0.0],
        },
        Action::Array {
            source: UUID_A.into(),
            kind: narwhal_automation::mirror_array::ArrayKind::Linear,
            count: 3,
            offset: Some([10.0, 0.0, 0.0]),
            axis_origin: None,
            axis_direction: None,
            angle_degrees: None,
        },
        Action::Revolve {
            source: UUID_A.into(),
            axis_start: [0.0, 0.0, 0.0],
            axis_end: [0.0, 0.0, 1.0],
            start_degrees: 0.0,
            end_degrees: 360.0,
            solid: true,
        },
        Action::Pipe {
            source: UUID_A.into(),
            radius: 1.5,
            cap: true,
        },
        Action::Extrude {
            source: UUID_A.into(),
            distance: 10.0,
            direction: [0.0, 0.0, 1.0],
            solid: true,
        },
        Action::Boolean {
            left: UUID_A.into(),
            right: UUID_B.into(),
            kind: BooleanKind::Difference,
        },
        Action::Loft {
            sections: vec![UUID_A.into(), UUID_B.into()],
        },
        Action::Join {
            sources: vec![UUID_A.into(), UUID_B.into()],
        },
        Action::Cap {
            source: UUID_A.into(),
        },
        Action::Bevel {
            source: UUID_A.into(),
            size: 0.5,
            chamfer: false,
            edges: None,
        },
        Action::Thickness {
            source: UUID_A.into(),
            distance: 1.0,
        },
        Action::Outline {
            source: UUID_A.into(),
        },
        Action::OffsetCurve {
            source: UUID_A.into(),
            distance: 2.0,
            plane_normal: [0.0, 0.0, 1.0],
        },
        Action::SplitCurve {
            source: UUID_A.into(),
            parameters: vec![0.25, 0.75],
        },
        Action::TrimCurve {
            source: UUID_A.into(),
            cutter: UUID_B.into(),
            keep_point: [0.0, 5.0, 0.0],
        },
        Action::Attributes {
            source: UUID_A.into(),
            name: Some("Part".into()),
            layer_id: None,
            color: Some([10, 20, 30]),
            visible: Some(true),
            user_text: None,
        },
        Action::CreateLayer {
            name: "Details".into(),
            parent_id: None,
            color: Some([40, 80, 160]),
        },
        Action::UpdateLayer {
            layer_id: UUID_A.into(),
            name: Some("Renamed".into()),
            color: Some([10, 20, 30]),
            visible: Some(true),
            locked: Some(false),
            make_current: Some(true),
        },
        Action::CreateGroup {
            object_ids: vec![UUID_A.into(), UUID_B.into()],
            name: Some("Hull Assembly".into()),
        },
        Action::Command {
            name: "Line".into(),
            options: std::collections::BTreeMap::from([(
                "both_sides".into(),
                serde_json::json!(false),
            )]),
            points: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
            objects: vec![],
        },
        Action::UpdateGroup {
            group_id: UUID_A.into(),
            add: vec![UUID_B.into()],
            remove: vec![],
        },
        Action::Ungroup {
            group_id: UUID_A.into(),
        },
        Action::InsertBlock {
            definition: "Bolt".into(),
            point: [1.0, 2.0, 3.0],
            rotation_degrees: 90.0,
            axis: [0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        },
        Action::CreateBlock {
            name: "Bolt".into(),
            object_ids: vec![UUID_A.into(), UUID_B.into()],
            base_point: [0.0, 0.0, 0.0],
        },
        Action::DocumentSettings {
            unit_system: Some("Inches".into()),
            scale_geometry: Some(true),
            absolute_tolerance: Some(0.001),
            angle_tolerance_degrees: Some(0.5),
            relative_tolerance: Some(0.005),
        },
    ]
}

fn batch_for_action(action: Action) -> Batch {
    let op = action_discriminator(&action);
    let replace = match &action {
        Action::Attributes { source, .. } => Some(source.clone()),
        _ => None,
    };
    Batch {
        label: format!("matrix-{op}"),
        steps: vec![Step {
            id: format!("step_{op}"),
            name: format!("Step {op}"),
            publish: true,
            replace,
            action,
        }],
    }
}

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
            include_selection: true,
        },
        document_context: "doc".into(),
        allow_reads: true,
    }
}

fn raw_tool_call(id: &str, name: &str, arguments: &Value) -> String {
    serde_json::to_string(&json!({
        "choices": [{
            "finish_reason": "tool_calls",
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": id,
                    "type": "function",
                    "function": {"name": name, "arguments": arguments.to_string()}
                }]
            }
        }]
    }))
    .unwrap()
}

fn schema_ops(schema: &Value) -> Vec<String> {
    schema["properties"]["steps"]["items"]["properties"]["action"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|variant| {
            variant["properties"]["op"]["const"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

fn assert_exact_unique_set(actual: &[String], expected: &[&str], label: &str) {
    let actual_set: BTreeSet<&str> = actual.iter().map(String::as_str).collect();
    let expected_set: BTreeSet<&str> = expected.iter().copied().collect();
    assert_eq!(
        actual.len(),
        actual_set.len(),
        "{label}: duplicate entries in {actual:?}"
    );
    assert_eq!(
        actual_set, expected_set,
        "{label}: mismatch between actual and expected sets"
    );
}

fn legacy_preconditions() -> Preconditions {
    Preconditions {
        document_session: "doc".into(),
        change_token: 1,
        selection: vec![],
        layer_id: UUID_A.into(),
        layer_locked: false,
        layer_visible: true,
        cplane: [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        ],
        units: "Millimeters".into(),
        tolerance: 0.001,
        command_idle: true,
    }
}

fn primitive_context() -> primitives::Context {
    primitives::Context {
        append: narwhal_automation::box_action::Context {
            document_session: UUID_A.into(),
            layer_id: UUID_B.into(),
            units: "Millimeters".into(),
            tolerance: 0.001,
            layer_available: true,
            command_idle: true,
            undo_ready: true,
        },
        undo_top_serial: 0,
        undo_next_serial: 1,
    }
}

#[test]
fn all_modeling_action_discriminators_match_schema_and_agent_inventory() {
    let expected_set: BTreeSet<&str> = EXPECTED_BATCH_ACTIONS.iter().copied().collect();
    assert_eq!(expected_set.len(), EXPECTED_BATCH_ACTIONS.len());

    let actions = sample_actions();
    let mut typed_ops = Vec::with_capacity(actions.len());
    for action in &actions {
        let op = action_discriminator(action);
        let serialized = serde_json::to_value(action).unwrap();
        assert_eq!(serialized["op"], op);
        let round_trip: Action = serde_json::from_value(serialized).unwrap();
        assert_eq!(&round_trip, action);
        typed_ops.push(op.to_string());
    }
    assert_exact_unique_set(&typed_ops, &EXPECTED_BATCH_ACTIONS, "modeling::Action");

    for (kind, expected) in [
        (BooleanKind::Union, "union"),
        (BooleanKind::Difference, "difference"),
        (BooleanKind::Intersection, "intersection"),
    ] {
        let boolean = Action::Boolean {
            left: UUID_A.into(),
            right: UUID_B.into(),
            kind,
        };
        let v = serde_json::to_value(boolean).unwrap();
        assert_eq!(v["kind"], expected);
    }

    let model_schema = modeling::schema();
    assert_exact_unique_set(
        &schema_ops(&model_schema),
        &EXPECTED_BATCH_ACTIONS,
        "modeling::schema",
    );

    let mcp = modeling::mcp_schema("narwhal.model");
    assert_eq!(mcp["properties"]["batch"], model_schema);

    let full_ops = actions::operations();
    assert_exact_unique_set(
        &schema_ops(&full_ops["batch_executor"]["arguments_schema"]),
        &EXPECTED_BATCH_ACTIONS,
        "actions::operations batch_executor schema",
    );

    let agent_ops = actions::agent_operations();
    let supported: Vec<String> = agent_ops["batch_executor"]["supported_actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_exact_unique_set(
        &supported,
        &EXPECTED_BATCH_ACTIONS,
        "actions::agent_operations supported_actions",
    );
}

#[test]
fn every_current_batch_action_validates_and_stages_through_all_gates() {
    for action in sample_actions() {
        let op = action_discriminator(&action);
        let batch = batch_for_action(action);
        assert_eq!(batch.validate(0.001), Ok(()), "{op} failed Batch::validate");

        let batch_val = serde_json::to_value(&batch).unwrap();
        let call_args: Map<String, Value> = serde_json::from_value(batch_val.clone()).unwrap();
        let tool_call = ToolCall {
            id: format!("call_{op}"),
            name: "narwhal_model".into(),
            arguments: call_args,
        };
        assert_eq!(
            catalog::validate(&tool_call),
            Ok(()),
            "{op} failed catalog::validate"
        );

        let mcp_args = Map::from_iter([
            ("request_id".into(), json!(format!("req-{op}"))),
            ("batch".into(), batch_val),
        ]);
        assert_eq!(
            modeling::validate_mcp("narwhal.model", &mcp_args),
            Ok(()),
            "{op} failed modeling::validate_mcp"
        );

        let mut gate = Gate::default();
        if op == "undo" {
            let box_batch = batch_for_action(Action::Box {
                origin: [0.0, 0.0, 0.0],
                size: [4.0, 8.0, 12.0],
            });
            let staged_box = gate
                .stage(owner(), "seed_box".into(), box_batch, context(0))
                .unwrap();
            let t_box = ticket(&staged_box);
            gate.decide(&t_box, &context(0), true).unwrap();
            gate.consume(&t_box, &context(0)).unwrap();
            gate.publication(
                &t_box,
                json!({
                    "applied": true,
                    "undo_serial": 7,
                    "objects": [{
                        "step": "step_box",
                        "object_id": UUID_A,
                        "valid": true,
                        "solid": true,
                        "airtight": true,
                        "volume": 384.0,
                        "bounds": [[0.0, 0.0, 0.0], [4.0, 8.0, 12.0]]
                    }]
                }),
                false,
            )
            .unwrap();
            gate.request_intent("undo");
            let staged = gate
                .stage(owner(), "undo_call".into(), batch, context(7))
                .unwrap();
            assert_eq!(staged["status"], "modeling_review_required");
            let t = ticket(&staged);
            gate.decide(&t, &context(7), true).unwrap();
            assert_eq!(
                gate.consume(&t, &context(7)).unwrap()["status"],
                "modeling_consumed"
            );
        } else {
            let staged = gate
                .stage(owner(), format!("rev_{op}"), batch.clone(), context(0))
                .unwrap();
            assert_eq!(staged["status"], "modeling_review_required", "{op}");
            let t = ticket(&staged);
            gate.decide(&t, &context(0), true).unwrap();
            assert_eq!(
                gate.consume(&t, &context(0)).unwrap()["status"],
                "modeling_consumed",
                "{op}"
            );
            gate.publication(
                &t,
                json!({"code": "skipped_fixture", "applied": false}),
                true,
            )
            .unwrap();

            gate.set_mode(Mode::Build).unwrap();
            let staged_build = gate
                .stage(owner(), format!("bld_{op}"), batch, context(0))
                .unwrap();
            let tb = ticket(&staged_build);
            if op == "undo_to" {
                // Decided locally even in Build mode (#1258).
                assert_eq!(staged_build["status"], "modeling_review_required", "{op}");
                gate.decide(&tb, &context(0), true).unwrap();
            } else {
                assert_eq!(staged_build["status"], "modeling_approved", "{op}");
            }
            assert_eq!(
                gate.consume(&tb, &context(0)).unwrap()["status"],
                "modeling_consumed",
                "{op}"
            );
        }
    }
}

#[test]
fn agent_surface_exposes_current_tools_and_excludes_legacy_and_disabled_routes() {
    let expected_agent_tools: [&str; 53] = [
        "narwhal_application_info",
        "narwhal_context_pack",
        "narwhal_document_summary",
        "narwhal_selection_summary",
        "narwhal_object_summary",
        "narwhal_objects",
        "narwhal_layers",
        "narwhal_groups",
        "narwhal_object_attributes",
        "narwhal_sub_objects",
        "narwhal_events_since",
        "narwhal_events_wait",
        "narwhal_history",
        "narwhal_blocks",
        "narwhal_block_instances",
        "narwhal_workspace",
        "narwhal_components",
        "narwhal_operations",
        "narwhal_commands",
        "narwhal_model",
        "narwhal_inspect",
        "narwhal_measure",
        "narwhal_capture_view",
        "narwhal_export",
        "narwhal_save",
        "narwhal_save_as",
        "narwhal_open",
        "narwhal_import",
        "narwhal_frame",
        "narwhal_view",
        "narwhal_select",
        "narwhal_curve_samples",
        "narwhal_compare_curves",
        "narwhal_revolved_profile_design",
        "narwhal_receipt_timeline",
        "narwhal_pinned_read",
        "narwhal_recipe_lineage",
        "narwhal_parameter_template",
        "narwhal_parameter_answers",
        "narwhal_capabilities",
        "narwhal_negative_space_design",
        "narwhal_compare_candidates",
        "narwhal_curve_detail_page",
        "narwhal_clearance_report",
        "narwhal_surface_samples",
        "narwhal_section_curve_family",
        "narwhal_loft_input_report",
        // #1050: complete in-app paths, draft-only or read-only; offered by subset
        // negotiation (catalog::SUBSET_ONLY_TOOLS), not in the default envelope.
        "narwhal_surface_net_variation",
        "narwhal_rail_pipe_design",
        "narwhal_draft",
        "narwhal_reconcile_resume",
        "narwhal_ui_state",
        "narwhal_show_panel",
    ];
    let draft_only_tools: [&str; 0] = [];
    let host_gated_tools: [&str; 0] = [];
    let legacy_compat_tools: [&str; 4] = [
        "narwhal_propose_circle",
        "narwhal_create_box",
        "narwhal_plan",
        "narwhal_verify",
    ];
    let disabled_or_internal_tools: [&str; 6] = [
        "narwhal_create_sphere",
        "narwhal_create_cylinder",
        "narwhal_create_cone",
        "stage_accepted_review",
        "consume_accepted_review",
        "stage_primitive_prototype",
    ];

    let agent_defs = catalog::agent_definitions();
    let agent_names: Vec<String> = agent_defs.iter().map(|t| t.name.clone()).collect();
    assert_exact_unique_set(
        &agent_names,
        &expected_agent_tools,
        "catalog::agent_definitions",
    );

    let full_defs = catalog::definitions();
    let full_names: Vec<String> = full_defs.iter().map(|t| t.name.clone()).collect();
    let expected_full: Vec<&str> = expected_agent_tools
        .iter()
        .chain(draft_only_tools.iter())
        .chain(legacy_compat_tools.iter())
        .chain(host_gated_tools.iter())
        .copied()
        .collect();
    assert_exact_unique_set(&full_names, &expected_full, "catalog::definitions");

    for legacy in legacy_compat_tools {
        assert!(!agent_names.iter().any(|n| n == legacy), "{legacy}");
        assert!(full_names.iter().any(|n| n == legacy), "{legacy}");
    }

    for disabled in disabled_or_internal_tools {
        assert!(!agent_names.iter().any(|n| n == disabled), "{disabled}");
        assert!(!full_names.iter().any(|n| n == disabled), "{disabled}");
        assert!(catalog::canonical(disabled).is_none(), "{disabled}");
        let call = ToolCall {
            id: "disabled".into(),
            name: disabled.into(),
            arguments: Map::new(),
        };
        assert_eq!(catalog::validate(&call), Err("unsupported_tool"));
        assert_eq!(
            modeling::validate_mcp(disabled, &Map::new()),
            Err("tool_not_allowed")
        );
    }

    // The compatibility provider envelope is bounded; full discovery remains complete.
    let mut conv = Conversation::new(1, binding()).unwrap();
    let ready = conv
        .begin(
            binding(),
            Some("Check capabilities".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let advertised: Vec<String> = ready["body"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_exact_unique_set(
        &advertised,
        &expected_agent_tools
            .iter()
            .copied()
            .filter(|name| !narwhal_automation::catalog::SUBSET_ONLY_TOOLS.contains(name))
            .collect::<Vec<_>>(),
        "Conversation::begin bounded advertised tools",
    );
    assert!(advertised.len() <= 24, "provider ceiling stays 24");

    // Both redundant discovery schemas omitted from the bounded envelope stay
    // explicitly negotiable as a subset.
    let mut negotiated = Conversation::new(2, binding()).unwrap();
    let explicit = negotiated
        .begin_with_tool_subset(
            binding(),
            Some("Discover".into()),
            Value::Null,
            30_000,
            4096,
            narwhal_automation::schema_sessions::TurnSchemaRequest {
                tool_subset: Some(vec![
                    "narwhal_capabilities".into(),
                    "narwhal_operations".into(),
                ]),
                expected_catalog_digest: None,
            },
        )
        .unwrap();
    let explicit_names: Vec<String> = explicit["body"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_exact_unique_set(
        &explicit_names,
        &["narwhal_capabilities", "narwhal_operations"],
        "explicitly negotiated discovery subset",
    );

    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let complete = conv.complete(
        token.clone(),
        binding(),
        Some(raw_tool_call("ops1", "narwhal_operations", &json!({}))),
        None,
    );
    assert_eq!(complete["status"], "tool_calls");
    let resolved = conv.resolve_call(&token, binding(), "ops1").unwrap();
    assert_eq!(resolved["kind"], "result");
    assert_eq!(resolved["output"], actions::agent_operations());
}

#[test]
fn agent_operations_and_full_operations_separate_batch_from_legacy_proposals() {
    let agent_ops = actions::agent_operations();
    assert_eq!(agent_ops["batch_executor"]["tool"], "narwhal_model");
    assert_eq!(agent_ops["batch_executor"]["mcp_tool"], "narwhal.model");
    assert_eq!(agent_ops["batch_executor"]["execution_available"], true);
    assert_eq!(
        agent_ops["batch_executor"]["schema_source"],
        "narwhal_model tool definition parameters"
    );
    assert!(
        agent_ops["batch_executor"]
            .get("arguments_schema")
            .is_none()
    );
    assert!(agent_ops.get("disabled_prototypes").is_none());
    assert!(agent_ops.get("planning_operations").is_none());

    let legacy_ops = agent_ops["operations"].as_array().unwrap();
    assert_eq!(legacy_ops.len(), 1);
    assert_eq!(legacy_ops[0]["command"], "Circle");
    assert_eq!(legacy_ops[0]["proposal_available"], true);
    assert_eq!(legacy_ops[0]["execution_available"], false);
    assert_eq!(
        legacy_ops[0]["scope"],
        "legacy_individual_proposal_only_not_batch_circle"
    );

    let read_pairs: Vec<(String, String)> = agent_ops["read_tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["name"].as_str().unwrap().to_string(),
                r["alias"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let expected_reads: Vec<(String, String)> = catalog::READS
        .iter()
        .map(|(n, a, _)| ((*n).to_string(), (*a).to_string()))
        .collect();
    assert_eq!(read_pairs, expected_reads);

    assert_eq!(
        agent_ops["inspection_tools"],
        json!([
            "narwhal_inspect",
            "narwhal_measure",
            "narwhal_frame",
            "narwhal_capture_view",
            "narwhal_curve_samples",
            "narwhal_compare_curves",
            "narwhal_pinned_read",
            "narwhal_recipe_lineage",
            "narwhal_compare_candidates",
            "narwhal_curve_detail_page",
            "narwhal_clearance_report",
            "narwhal_surface_samples",
            "narwhal_loft_input_report"
        ])
    );

    let full_ops = actions::operations();
    assert_eq!(full_ops["batch_executor"]["execution_available"], true);
    assert_eq!(
        full_ops["provenance"]["registry_membership_is_not_execution_support"],
        true
    );
    for scope_key in [
        "operations",
        "disabled_prototypes",
        "planning_operations",
        "batch_executor",
    ] {
        assert!(
            full_ops["route_scopes"][scope_key]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "missing route_scopes.{scope_key}"
        );
    }

    let full_legacy = full_ops["operations"].as_array().unwrap();
    let circle_row = full_legacy
        .iter()
        .find(|row| row["operation"] == "circle")
        .unwrap();
    assert_eq!(circle_row["proposal_available"], true);
    assert_eq!(circle_row["execution_available"], false);
    assert_eq!(circle_row["implementation_status"], "proposal_only");
    assert_eq!(
        circle_row["channels"],
        json!({"assistant": false, "mcp": false})
    );

    let box_row = full_legacy
        .iter()
        .find(|row| row["operation"] == "box")
        .unwrap();
    assert_eq!(box_row["proposal_available"], true);
    assert_eq!(box_row["execution_available"], true);
    assert_eq!(box_row["requires_explicit_ui_approval"], true);
    assert_eq!(box_row["implementation_status"], "implemented");
    assert_eq!(
        box_row["channels"],
        json!({"assistant": true, "mcp": false})
    );

    let disabled = full_ops["disabled_prototypes"].as_array().unwrap();
    let disabled_names: Vec<String> = disabled
        .iter()
        .map(|r| r["operation"].as_str().unwrap().to_string())
        .collect();
    assert_exact_unique_set(
        &disabled_names,
        &["sphere", "cylinder", "cone"],
        "disabled_prototypes",
    );
    for row in disabled {
        assert_eq!(row["prototype_implemented"], true);
        assert_eq!(row["execution_available"], false);
        assert_eq!(row["proposal_available"], false);
        assert_eq!(row["implementation_status"], "prototype_only");
        assert_eq!(row["channels"], json!({"assistant": false, "mcp": false}));
    }

    let planning = actions::planning_operations();
    assert_eq!(full_ops["planning_operations"], planning);
    let planning_rows = planning.as_array().unwrap();
    let planning_names: Vec<String> = planning_rows
        .iter()
        .map(|r| r["operation"].as_str().unwrap().to_string())
        .collect();
    assert_exact_unique_set(
        &planning_names,
        &["curve", "loft", "pipe", "boolean_difference"],
        "planning_operations",
    );
    for row in planning_rows {
        assert_eq!(row["execution_available"], false);
    }
}

#[test]
fn legacy_disabled_primitives_and_proposal_routes_do_not_disable_current_batches() {
    // Batch combining actions whose legacy counterparts are disabled prototypes
    // (sphere, cylinder, cone), proposal-only (circle), or planning-only
    // (curve, loft, pipe, boolean) must still validate, stage, approve, and
    // consume on both assistant and MCP modeling routes.
    let batch_json = json!({
        "label": "batch_with_legacy_counterparts",
        "steps": [
            {"id": "c1", "name": "Circle1", "publish": false, "replace": null,
             "action": {"op": "circle", "center": [0, 0, 0], "radius": 5}},
            {"id": "c2", "name": "Circle2", "publish": false, "replace": null,
             "action": {"op": "circle", "center": [0, 0, 10], "radius": 4}},
            {"id": "crv", "name": "Curve", "publish": false, "replace": null,
             "action": {"op": "curve", "points": [[0,0,0],[3,1,0],[6,1,0],[9,0,0]], "closed": false}},
            {"id": "lft", "name": "Loft", "publish": true, "replace": null,
             "action": {"op": "loft", "sections": ["c1", "c2"]}},
            {"id": "pip", "name": "Pipe", "publish": true, "replace": null,
             "action": {"op": "pipe", "source": "crv", "radius": 0.5, "cap": true}},
            {"id": "sph", "name": "Sphere", "publish": false, "replace": null,
             "action": {"op": "sphere", "center": [0, 0, 0], "radius": 3}},
            {"id": "cyl", "name": "Cylinder", "publish": false, "replace": null,
             "action": {"op": "cylinder", "center": [0, 0, 0], "radius": 1, "height": 8}},
            {"id": "con", "name": "Cone", "publish": true, "replace": null,
             "action": {"op": "cone", "center": [8, 0, 0], "radius": 2, "height": 6}},
            {"id": "bool", "name": "Boolean", "publish": true, "replace": null,
             "action": {"op": "boolean", "left": "sph", "right": "cyl", "kind": "difference"}}
        ]
    });

    let batch: Batch = serde_json::from_value(batch_json.clone()).unwrap();
    assert_eq!(batch.validate(0.001), Ok(()));

    let mcp_args = Map::from_iter([
        ("request_id".into(), json!("mcp-batch-1")),
        ("batch".into(), batch_json.clone()),
    ]);
    assert_eq!(modeling::validate_mcp("narwhal.model", &mcp_args), Ok(()));

    // Assistant Conversation route: stage -> decide -> consume.
    let mut conv = Conversation::new(1, binding()).unwrap();
    let ready = conv
        .begin(
            binding(),
            Some("Build part".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let token: Token = serde_json::from_value(ready["token"].clone()).unwrap();
    let complete = conv.complete(
        token.clone(),
        binding(),
        Some(raw_tool_call("m1", "narwhal_model", &batch_json)),
        None,
    );
    assert_eq!(complete["status"], "tool_calls");

    let staged = conv
        .stage_modeling(token, binding(), "m1".into(), context(0))
        .unwrap();
    assert_eq!(staged["status"], "modeling_review_required");
    let t = ticket(&staged);
    conv.decide_modeling(t.clone(), binding(), context(0), true)
        .unwrap();
    assert_eq!(
        conv.consume_modeling(t, binding(), context(0)).unwrap()["status"],
        "modeling_consumed"
    );

    // MCP external_modeling route on a fresh conversation also succeeds.
    let mut mcp_conv = Conversation::new(2, binding()).unwrap();
    let mcp_staged = mcp_conv
        .external_modeling(binding(), "mcp-batch-1".into(), batch, context(0))
        .unwrap();
    assert_eq!(mcp_staged["status"], "modeling_review_required");
    let mt = ticket(&mcp_staged);
    mcp_conv
        .decide_modeling(mt.clone(), binding(), context(0), true)
        .unwrap();
    assert_eq!(
        mcp_conv
            .consume_modeling(mt, binding(), context(0))
            .unwrap()["status"],
        "modeling_consumed"
    );

    // Confirm legacy proposal/prototype/planner routes remain non-executing in parallel.
    let mut legacy_circle_gate = ActionGate::default();
    let proposal = legacy_circle_gate
        .stage_for(
            owner(),
            CircleArgs {
                center: [0.0, 0.0, 0.0],
                radius: 5.0,
            },
            Some(legacy_preconditions()),
        )
        .unwrap();
    let review = legacy_circle_gate
        .review(proposal.clone(), Some(legacy_preconditions()), true)
        .unwrap();
    assert_eq!(review["dispatch_enabled"], false);
    let prod_check = legacy_circle_gate
        .production_check(proposal.id, Some(legacy_preconditions()))
        .unwrap();
    assert_eq!(prod_check["dispatch_enabled"], false);
    assert_eq!(
        prod_check["blocker"],
        "main_command_undo_dispatch_not_integrated"
    );

    let mut legacy_prim_gate = primitives::Gate::default();
    let prim_ctx = primitive_context();
    let prim_staged = legacy_prim_gate
        .stage(
            owner(),
            primitives::Arguments::Sphere {
                center: [0.0, 0.0, 0.0],
                radius: 3.0,
            },
            prim_ctx.clone(),
        )
        .unwrap();
    assert_eq!(prim_staged["prototype_only"], true);
    assert_eq!(prim_staged["live_enabled"], false);
    let prim_prop: primitives::Proposal =
        serde_json::from_value(prim_staged["proposal"].clone()).unwrap();
    let prim_decided = legacy_prim_gate
        .decide(prim_prop.clone(), prim_ctx.clone(), true)
        .unwrap();
    assert_eq!(prim_decided["live_enabled"], false);
    let prim_taken = legacy_prim_gate.take(prim_prop, prim_ctx).unwrap();
    assert_eq!(prim_taken["live_enabled"], false);

    let legacy_plan = Plan {
        version: 1,
        goal: "Plan legacy operations".into(),
        units: "Millimeters".into(),
        intent: Intent::Manufacturable,
        scope_requirement: ScopeRequirement::DocumentContext,
        questions: vec![],
        steps: vec![
            plan::Step {
                id: "crv".into(),
                depends_on: vec![],
                inputs: vec![],
                action: plan::Action::Curve {
                    points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
                },
                expected: Expected {
                    kind: OutputKind::Curve,
                    count: 1,
                },
                verify: vec![Predicate::ExactGeometry],
            },
            plan::Step {
                id: "lft".into(),
                depends_on: vec![],
                inputs: vec![
                    InputRef::Object(UUID_A.into()),
                    InputRef::Object(UUID_B.into()),
                ],
                action: plan::Action::Loft {
                    style: LoftStyle::Normal,
                },
                expected: Expected {
                    kind: OutputKind::Surface,
                    count: 1,
                },
                verify: vec![Predicate::ExactGeometry],
            },
            plan::Step {
                id: "pip".into(),
                depends_on: vec![],
                inputs: vec![InputRef::Object(UUID_A.into())],
                action: plan::Action::Pipe {
                    radius: 1.0,
                    cap: Cap::Flat,
                },
                expected: Expected {
                    kind: OutputKind::Solid,
                    count: 1,
                },
                verify: vec![Predicate::ExactGeometry, Predicate::Airtight],
            },
            plan::Step {
                id: "bld".into(),
                depends_on: vec![],
                inputs: vec![
                    InputRef::Object(UUID_A.into()),
                    InputRef::Object(UUID_B.into()),
                ],
                action: plan::Action::BooleanDifference {},
                expected: Expected {
                    kind: OutputKind::Solid,
                    count: 1,
                },
                verify: vec![Predicate::ExactGeometry, Predicate::Airtight],
            },
            plan::Step {
                id: "bx".into(),
                depends_on: vec![],
                inputs: vec![],
                action: plan::Action::Box(BoxArgs {
                    origin: [0.0, 0.0, 0.0],
                    size: [2.0, 2.0, 2.0],
                }),
                expected: Expected {
                    kind: OutputKind::Solid,
                    count: 1,
                },
                verify: vec![Predicate::ExactGeometry, Predicate::Airtight],
            },
        ],
    };
    let preflight = legacy_plan.preflight(&plan::Evidence::default()).unwrap();
    assert_eq!(preflight["executed"], false);
    for (idx, expected_exec) in [
        (0usize, false),
        (1usize, false),
        (2usize, false),
        (3usize, false),
        (4usize, true),
    ] {
        assert_eq!(preflight["steps"][idx]["executor_available"], expected_exec);
        assert_eq!(preflight["steps"][idx]["can_execute_now"], false);
    }
}
