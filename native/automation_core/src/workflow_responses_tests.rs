//! OpenAI Responses normalization, replay, refusal and budgets through the workflow ABI.
//! Fixtures are literal official wire shapes, not the adapter's serializer. No HTTP.
use crate::workflow_harness::*;
use serde_json::{Value, json};

const READ: &str = "narwhal_document_summary";

fn call() -> Value {
    function("call_1", "fc_item", READ, "{}")
}
fn call_with(call_id: &str, item_id: &str) -> Value {
    function(call_id, item_id, READ, "{}")
}
fn text() -> Value {
    message("A literal answer.", "msg_1")
}
fn s() -> Session {
    Session::new(RESPONSES)
}
fn finish(s: &Session, data: &Value) -> Value {
    s.reply(&s.ask("Inspect without modifying CAD."), data)
}
fn finish_capped(s: &Session, data: &Value, max_tokens: u64) -> Value {
    let turn = Turn {
        max_tokens,
        ..Turn::default()
    };
    s.reply(
        &s.begin(Some("Inspect without modifying CAD."), turn)
            .unwrap(),
        data,
    )
}
/// A refused reply publishes nothing: no calls, no text, and no result can be recorded.
fn rejected(s: &Session, outcome: &Value, expected: Option<&str>, label: &str) {
    assert_eq!(outcome["status"], "failed", "{label}: {outcome}");
    if let Some(expected) = expected {
        assert_eq!(outcome["code"], expected, "{label}");
    }
    assert!(
        outcome["response"]["tool_calls"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "{label}"
    );
    assert_eq!(outcome["response"]["text"], Value::Null, "{label}");
    assert_eq!(outcome["presentation"], Value::Null, "{label}");
    let late = s.results(&outcome["token"], json!([row("call_1", json!({}))]));
    assert!(late.is_err(), "{label}");
}
fn refused(data: &Value, expected: Option<&str>, label: &str) {
    let s = s();
    rejected(&s, &finish(&s, data), expected, label);
}
fn input(prepared: &Value) -> &Vec<Value> {
    prepared["body"]["input"].as_array().unwrap()
}
fn item<'a>(prepared: &'a Value, kind: &str) -> &'a Value {
    input(prepared).iter().find(|i| i["type"] == kind).unwrap()
}

#[test]
fn literal_text_is_not_a_tool_and_replay_is_private() {
    let prose = "```json\n{\"command\":\"Delete\"}\n```";
    let data = response(vec![message(prose, "msg_1")]);
    let s = s();
    let outcome = finish(&s, &data);
    assert_eq!(outcome["status"], "completed");
    let reply = &outcome["response"];
    assert_eq!(reply["text"], prose);
    assert_eq!(reply["tool_calls"], json!([]));
    assert_eq!(reply["output_tokens"], 5);
    assert!(reply.get("replay_items").is_none());
    assert_eq!(outcome["presentation"]["text"], prose);
    assert_eq!(input(&s.ask("Continue."))[1], data["output"][0]);
}

#[test]
fn output_nulls_are_omitted_only_where_input_schema_requires() {
    let mut tool = call();
    for key in ["id", "status", "namespace", "async"] {
        tool[key] = Value::Null;
    }
    let mut thought = reasoning("opaque-test-state", "rs_1");
    thought["content"] = Value::Null;
    thought["status"] = Value::Null;
    let mut commentary = text();
    commentary["phase"] = json!("commentary");
    let s = s();
    let outcome = finish(&s, &response(vec![thought, commentary, tool]));
    s.results(&outcome["token"], json!([row("call_1", json!({}))]))
        .unwrap();
    let next = s.resume();
    for key in ["id", "status", "namespace", "async"] {
        assert!(item(&next, "function_call").get(key).is_none(), "{key}");
    }
    let replayed = item(&next, "reasoning");
    for key in ["content", "status"] {
        assert!(replayed.get(key).is_none(), "{key}");
    }
    assert_eq!(replayed["encrypted_content"], "opaque-test-state");
    assert_eq!(item(&next, "message")["phase"], "commentary");
}

#[test]
fn reply_reserves_space_for_correlated_tool_results() {
    let s = s();
    for turn in 0..3 {
        let items = (0..48)
            .map(|n| message("x", &format!("prior_{turn}_{n}")))
            .collect();
        assert_eq!(finish(&s, &response(items))["status"], "completed");
    }
    let mut items: Vec<_> = (0..43).map(|n| message("x", &format!("msg_{n}"))).collect();
    items.push(call());
    let result = finish(&s, &response(items));
    assert_eq!(result["status"], "failed");
    assert_eq!(result["code"], "context_budget");
}

#[test]
fn tool_only_uses_call_id_not_replay_item_id() {
    let s = s();
    let outcome = finish(&s, &response(vec![call()]));
    assert_eq!(outcome["status"], "tool_calls");
    assert_eq!(outcome["response"]["text"], "");
    let accepted = &outcome["response"]["tool_calls"][0];
    assert_eq!(accepted["id"], "call_1");
    assert_eq!(accepted["name"], READ);
    assert_eq!(accepted["arguments"], json!({}));
    assert_eq!(outcome["presentation"]["text"], "");
    assert!(s.begin(None, Turn::default()).is_err());
    s.results(
        &outcome["token"],
        json!([row("call_1", json!({"units":"Millimeters"}))]),
    )
    .unwrap();
    let next = s.resume();
    let result = input(&next).last().unwrap();
    assert_eq!(result["type"], "function_call_output");
    assert_eq!(result["call_id"], "call_1");
    let output: Value = serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
    assert_eq!(
        output,
        json!({"is_error":false,"output":{"units":"Millimeters"}})
    );
}

#[test]
fn malformed_double_encoded_and_duplicate_key_arguments_are_atomic() {
    for (label, arguments) in [
        ("malformed", "{"),
        ("double-json", "\"{}\""),
        ("array", "[]"),
        ("null", "null"),
        ("duplicate-key", "{\"offset\":0,\"offset\":1,\"limit\":1}"),
        ("extra-key", "{\"execute\":true}"),
    ] {
        let name = if label == "duplicate-key" {
            "narwhal_objects"
        } else {
            READ
        };
        let data = response(vec![call(), function("call_2", "fc_2", name, arguments)]);
        refused(&data, None, label);
    }
    let s = s();
    let raw = response(vec![call()]).to_string();
    let envelope = raw.rfind("\"status\":\"completed\"").unwrap();
    let raw = format!(
        "{}\"status\":\"failed\",{}",
        &raw[..envelope],
        &raw[envelope..]
    );
    let outcome = s.raw(&s.ask("Ask."), &raw);
    rejected(&s, &outcome, Some("invalid_json"), "duplicate envelope key");
}

#[test]
fn duplicate_item_and_call_ids_and_completed_call_replay_are_refused() {
    for (label, items) in [
        ("item", vec![call(), call_with("call_2", "fc_item")]),
        ("call", vec![call(), call_with("call_1", "fc_2")]),
        (
            "cross-kind-item",
            vec![message("A literal answer.", "fc_item"), call()],
        ),
    ] {
        refused(&response(items), None, label);
    }
    let s = s();
    let first = finish(&s, &response(vec![call()]));
    assert_eq!(first["status"], "tool_calls");
    s.results(&first["token"], json!([row("call_1", json!({}))]))
        .unwrap();
    let replay = s.reply(&s.resume(), &response(vec![call_with("call_1", "fc_new")]));
    rejected(&s, &replay, Some("replayed_tool_call"), "replayed call");
}

#[test]
fn unknown_item_id_reversed_and_duplicate_results_do_not_consume_calls() {
    let s = s();
    let first = finish(&s, &response(vec![call(), call_with("call_2", "fc_2")]));
    assert_eq!(first["status"], "tool_calls");
    let (one, two) = (row("call_1", json!({})), row("call_2", json!({})));
    for (label, results) in [
        ("unknown", json!([row("unknown", json!({})), two])),
        ("item-not-call", json!([row("fc_item", json!({})), two])),
        ("reversed", json!([two, one])),
        ("duplicate", json!([one, one])),
        ("missing", json!([one])),
    ] {
        assert!(s.results(&first["token"], results).is_err(), "{label}");
    }
    s.results(&first["token"], json!([one, two])).unwrap();
    let next = s.resume();
    let items = input(&next);
    assert_eq!(
        items[items.len() - 2..]
            .iter()
            .map(|i| &i["call_id"])
            .collect::<Vec<_>>(),
        ["call_1", "call_2"]
    );
}

#[test]
fn refusal_nonfinal_and_provider_errors_accept_no_calls_or_text() {
    let mut cases = Vec::new();
    for status in ["incomplete", "failed", "cancelled", "queued", "in_progress"] {
        let mut data = response(vec![call(), message("Must not publish.", "msg_1")]);
        data["status"] = json!(status);
        cases.push((status, data));
    }
    let mut refusal = text();
    refusal["content"] = json!([{"type":"refusal","refusal":"private-refusal-canary"}]);
    cases.push(("refusal", response(vec![call(), refusal])));
    let mut data = response(vec![call()]);
    data["error"] = json!({"code":"server_error","message":"private-provider-canary"});
    cases.push(("provider-error", data));
    let mut data = response(vec![call()]);
    data["incomplete_details"] = json!({"reason":"max_output_tokens"});
    cases.push(("incomplete-details", data));
    for (label, mut item) in [("nonfinal-message", text()), ("nonfinal-call", call())] {
        item["status"] = json!("in_progress");
        cases.push((
            label,
            response(vec![call_with("other", "other_item"), item]),
        ));
    }
    for (label, data) in cases {
        let s = s();
        let outcome = finish(&s, &data);
        rejected(&s, &outcome, None, label);
        assert!(!outcome.to_string().contains("private-"), "{label} leaked");
    }
}

#[test]
fn usage_zero_missing_null_bool_and_output_token_cap() {
    for (label, usage, expected) in [
        ("zero", json!({"output_tokens":0}), json!(0)),
        ("missing", Value::Null, Value::Null),
        ("null", Value::Null, Value::Null),
        ("positive", json!({"output_tokens":9}), json!(9)),
    ] {
        let mut data = response(vec![text()]);
        data["usage"] = usage;
        if label == "missing" {
            data.as_object_mut().unwrap().remove("usage");
        }
        let outcome = finish_capped(&s(), &data, 10);
        assert_eq!(outcome["status"], "completed", "{label}");
        assert_eq!(outcome["response"]["output_tokens"], expected, "{label}");
    }
    for (label, tokens, expected) in [
        ("bool", json!(true), "invalid_usage"),
        ("field-null", Value::Null, "invalid_usage"),
        ("negative", json!(-1), "invalid_usage"),
        ("float", json!(1.5), "invalid_usage"),
        ("over-cap", json!(11), "output_token_limit"),
    ] {
        let mut data = response(vec![call()]);
        data["usage"] = json!({"output_tokens":tokens});
        let s = s();
        let outcome = finish_capped(&s, &data, 10);
        rejected(&s, &outcome, Some(expected), label);
    }
}

#[test]
fn hosted_multimedia_and_unreplayable_reasoning_are_refused() {
    let mut unsupported = vec![
        json!({"id":"ws_1","type":"web_search_call","status":"completed",
            "action":{"type":"search","query":"CAD"}}),
        json!({"id":"fs_1","type":"file_search_call","status":"completed",
            "queries":["CAD"],"results":null}),
        json!({"id":"ci_1","type":"code_interpreter_call","status":"completed",
            "container_id":"container_1","code":"print(1)","outputs":[]}),
        json!({"id":"ig_1","type":"image_generation_call","status":"completed","result":"AA=="}),
        json!({"id":"mc_1","type":"mcp_call","name":"execute","server_label":"remote",
            "arguments":"{}","output":"done","error":null}),
    ];
    for kind in ["output_audio", "output_image"] {
        let mut item = text();
        item["content"] = json!([{"type":kind,"data":"AA=="}]);
        unsupported.push(item);
    }
    for opaque in [Value::Null, json!("")] {
        let mut item = reasoning("", "rs_1");
        item["encrypted_content"] = opaque;
        unsupported.push(item);
    }
    let mut item = reasoning("opaque-test-state", "rs_1");
    item.as_object_mut().unwrap().remove("encrypted_content");
    unsupported.push(item);
    for item in unsupported {
        let label = item.to_string();
        refused(&response(vec![call(), item]), None, &label);
    }
    for (key, value) in [
        ("store", json!(true)),
        ("background", json!(true)),
        ("truncation", json!("auto")),
        ("previous_response_id", json!("resp_old")),
        ("conversation", json!({"id":"conv_1"})),
    ] {
        let mut data = response(vec![call()]);
        data[key] = value;
        refused(&data, None, key);
    }
}

/// The provider-facing default surface: the read aliases plus the general modeling tools.
/// Legacy proposal/box/plan/verify tools stay callable but unadvertised, and subset-only
/// specialist tools are negotiable, never in this default envelope.
const ADVERTISED: [&str; 24] = [
    "narwhal_application_info",
    "narwhal_capture_view",
    "narwhal_compare_curves",
    "narwhal_components",
    "narwhal_curve_samples",
    "narwhal_document_summary",
    "narwhal_export",
    "narwhal_frame",
    "narwhal_groups",
    "narwhal_inspect",
    "narwhal_layers",
    "narwhal_measure",
    "narwhal_model",
    "narwhal_negative_space_design",
    "narwhal_object_summary",
    "narwhal_objects",
    "narwhal_parameter_answers",
    "narwhal_parameter_template",
    "narwhal_pinned_read",
    "narwhal_receipt_timeline",
    "narwhal_recipe_lineage",
    "narwhal_revolved_profile_design",
    "narwhal_selection_summary",
    "narwhal_workspace",
];

#[test]
fn flat_read_catalog_consent_and_circle_remain_proposal_only() {
    let s = s();
    let prepared = s.ask("Discover operations.");
    let tools = &prepared["body"]["tools"];
    let mut names = strings(tools, "name");
    names.sort();
    assert_eq!(names, ADVERTISED);
    for tool in tools.as_array().unwrap() {
        assert_eq!(tool["type"], "function");
        assert_eq!(tool["strict"], false);
        assert_eq!(tool["parameters"]["type"], "object");
        assert!(tool.get("function").is_none());
    }
    let discover = function("call_1", "fc_item", "narwhal_operations", "{}");
    let outcome = s.reply(&prepared, &response(vec![discover]));
    assert_eq!(outcome["status"], "tool_calls");
    let operations = s.native_result(&outcome["token"], "call_1");
    let circle = operations["operations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|op| op["command"] == "Circle")
        .unwrap();
    assert_eq!(circle["proposal_available"], true);
    assert_eq!(circle["execution_available"], false);
    s.results(
        &outcome["token"],
        json!([row("call_1", operations.clone())]),
    )
    .unwrap();
    let propose = function(
        "proposal",
        "fc_proposal",
        "narwhal_propose_circle",
        "{\"center\":[2,3,4],\"radius\":7}",
    );
    let outcome = s.reply(&s.resume(), &response(vec![propose]));
    assert_eq!(outcome["status"], "tool_calls");
    assert_eq!(
        s.resolve(&outcome["token"], "proposal").unwrap()["kind"],
        "proposal_only"
    );
    let proposal = s
        .exchange(json!({"op":"propose_circle","token":outcome["token"],
            "binding":s.binding(),"call_id":"proposal","expected":null}))
        .unwrap();
    assert_eq!(proposal["dispatch_enabled"], false);
    assert_eq!(proposal["proposal"]["expected"], Value::Null);
    let review = s.exchange(json!({"op":"review_proposal","binding":s.binding(),
        "proposal":proposal["proposal"],"current":null,"accepted":true}));
    assert_eq!(code(review), "authoritative_preconditions_required");
    assert!(
        s.exchange(json!({"op":"execute","command":"Circle"}))
            .is_err()
    );
}

#[test]
fn consent_or_selection_toggle_off_grants_no_tools() {
    for (allow, selection) in [(false, true), (true, false)] {
        let mut s = Session::open(RESPONSES, allow);
        s.include_selection = selection;
        let prepared = s.ask("Inspect.");
        assert!(
            prepared["body"]
                .get("tools")
                .is_none_or(|t| t.as_array().unwrap().is_empty())
        );
        let outcome = s.reply(&prepared, &response(vec![call()]));
        rejected(&s, &outcome, Some("tools_not_authorized"), "no grant");
    }
    let shell = function("call_1", "fc_item", "shell", "{}");
    refused(&response(vec![shell]), Some("unsupported_tool"), "shell");
}

fn calls(prefix: &str, count: usize) -> Value {
    response(
        (0..count)
            .map(|i| call_with(&format!("call_{prefix}{i}"), &format!("fc_{prefix}{i}")))
            .collect(),
    )
}

#[test]
fn sixteen_calls_per_reply_and_sixty_four_total_actions() {
    let accepted = |outcome: &Value| outcome["response"]["tool_calls"].as_array().unwrap().len();
    let outcome = finish(&s(), &calls("", 16));
    assert_eq!(outcome["status"], "tool_calls");
    assert_eq!(accepted(&outcome), 16);

    // Seventeen are refused at the parser and retried once, with no authority changed; a
    // second oversized reply fails closed.
    let retried = s();
    let outcome = finish(&retried, &calls("", 17));
    assert_eq!(outcome["status"], "retryable_provider_limit");
    assert_eq!(outcome["code"], "tool_call_limit");
    assert_eq!(outcome["automatic_retry"], true);
    assert_eq!(outcome["current_reply_calls_accepted"], false);
    let outcome = retried.reply(&retried.resume(), &calls("", 17));
    assert_eq!(outcome["status"], "failed");
    assert_eq!(outcome["code"], "tool_call_limit");

    let s = s();
    for turn in 0..16 {
        let outcome = finish(&s, &calls(&format!("{turn}_"), 4));
        assert_eq!(outcome["status"], "tool_calls");
        assert_eq!(accepted(&outcome), 4);
        let rows: Vec<_> = (0..4)
            .map(|i| row(&format!("call_{turn}_{i}"), json!({})))
            .collect();
        s.results(&outcome["token"], json!(rows)).unwrap();
    }
    let ninth = finish(&s, &response(vec![call_with("ninth", "fc_ninth")]));
    rejected(&s, &ninth, Some("action_budget"), "sixty-fifth action");
}

#[test]
fn turn_and_total_token_budgets_and_8192_request_cap() {
    let turns = s();
    let over = Turn {
        max_tokens: 8193,
        ..Turn::default()
    };
    assert!(turns.begin(Some("Ask."), over).is_err());
    for _ in 0..24 {
        let mut data = response(vec![text()]);
        data.as_object_mut().unwrap().remove("usage");
        assert_eq!(finish(&turns, &data)["status"], "completed");
    }
    assert_eq!(
        code(turns.begin(Some("Ninth."), Turn::default())),
        "turn_budget"
    );
    let s = s();
    let mut data = response(vec![text()]);
    data["usage"]["output_tokens"] = json!(4096);
    for turn in 0..9 {
        let outcome = finish_capped(&s, &data, 4096);
        if turn < 8 {
            assert_eq!(outcome["status"], "completed", "{turn}");
        } else {
            assert_eq!(outcome["status"], "failed");
            assert_eq!(outcome["code"], "token_budget");
        }
    }
}

#[test]
fn opaque_replay_counts_toward_individual_and_total_output_bytes() {
    // UTF-8 exceeds 32 KiB although the character count and visible text do not.
    let data = response(vec![reasoning(&"é".repeat(17000), "rs_1"), call()]);
    refused(&data, Some("normalized_output_limit"), "opaque bytes");
    let s = s();
    for turn in 0..3 {
        let mut data = response(vec![
            reasoning(&"x".repeat(24000), &format!("rs_{turn}")),
            message("ok", &format!("msg_{turn}")),
        ]);
        data.as_object_mut().unwrap().remove("usage");
        let outcome = finish(&s, &data);
        if turn < 2 {
            assert_eq!(outcome["status"], "completed", "{turn}");
        } else {
            assert_eq!(outcome["status"], "failed");
            assert_eq!(outcome["code"], "output_budget");
        }
    }
}

#[test]
fn raw_replay_and_user_history_share_64k_context_budget() {
    let s = s();
    for turn in 0..3 {
        let prepared = s.ask(&"u".repeat(7000));
        let mut data = response(vec![
            reasoning(&"x".repeat(21000), &format!("rs_{turn}")),
            message("ok", &format!("msg_{turn}")),
        ]);
        data["usage"] = Value::Null;
        let outcome = s.reply(&prepared, &data);
        // Replay alone is below 64 KiB; user history pushes only the context over.
        if turn < 2 {
            assert_eq!(outcome["status"], "completed", "{turn}");
        } else {
            assert_eq!(outcome["status"], "failed");
            assert_eq!(outcome["code"], "context_budget");
        }
    }
}
