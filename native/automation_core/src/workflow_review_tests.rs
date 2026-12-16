//! Human approval through the workflow ABI: the one-use box gate, and accepted reviews of
//! the disabled primitive fixtures (plan revisions, publication races, disposal). Review
//! contexts and clock advances are policy inputs, never document evidence; no geometry.
use crate::workflow_harness::*;
use crate::workflow_session_tests::fixtures;
use serde_json::{Value, json};

fn stage_box() -> (Session, Value, Value) {
    let s = Session::new("openai_compatible");
    let token = s.ask("Make a cube")["token"].clone();
    let calls = [(
        "cube",
        "narwhal_create_box",
        json!({"origin":[1,2,3],"size":[10,10,10]}),
    )];
    let out = s.finish(&json!({"token":token}), "", &calls);
    assert_eq!(out["status"], "tool_calls");
    let proposal = propose(&s, &token).unwrap()["proposal"].clone();
    (s, token, proposal)
}
fn propose(s: &Session, token: &Value) -> Result<Value, Value> {
    s.exchange(
        json!({"op":"propose_box","token":token,"binding":s.binding(),"call_id":"cube",
        "context":box_context()}),
    )
}
fn decide(s: &Session, proposal: &Value, current: Value, accepted: bool) -> Result<Value, Value> {
    s.exchange(
        json!({"op":"decide_box","binding":s.binding(),"proposal":proposal,"current":current,
        "accepted":accepted}),
    )
}

#[test]
fn approved_box_is_typed_and_one_use() {
    let (s, token, proposal) = stage_box();
    assert_eq!(s.resolve(&token, "cube").unwrap()["kind"], "box_proposal");
    let approved = decide(&s, &proposal, box_context(), true).unwrap();
    assert_eq!(approved["status"], "approved_box");
    assert!(same(
        &approved["arguments"],
        &json!({"origin":[1,2,3],"size":[10,10,10]})
    ));
    assert!(decide(&s, &proposal, box_context(), true).is_err());
    assert!(propose(&s, &token).is_err());
}

#[test]
fn cancelled_box_is_never_approved() {
    let (s, _, proposal) = stage_box();
    assert_eq!(
        decide(&s, &proposal, box_context(), false).unwrap()["status"],
        "rejected"
    );
    assert!(decide(&s, &proposal, box_context(), true).is_err());
}

#[test]
fn provider_and_generation_changes_invalidate_box_approval() {
    let (mut s, _, proposal) = stage_box();
    s.model = "other".into();
    assert!(decide(&s, &proposal, box_context(), true).is_err());
}

#[test]
fn box_document_units_and_layer_state_are_pinned() {
    let (s, _, proposal) = stage_box();
    let mut altered = box_context();
    altered["units"] = json!("Inches");
    assert!(decide(&s, &proposal, altered, true).is_err());
}

#[test]
fn forged_box_dimensions_and_missing_approval_are_rejected() {
    let (s, _, proposal) = stage_box();
    let mut forged = proposal.clone();
    forged["arguments"] = json!({"origin":[1,2,3],"size":[100,100,100]});
    assert!(decide(&s, &forged, box_context(), true).is_err());
    s.exchange(json!({"op":"reset","binding":s.binding()}))
        .unwrap();
    assert!(decide(&s, &proposal, box_context(), true).is_err());
}

#[test]
fn box_catalog_bounds_and_append_scope() {
    let s = Session::new("openai_compatible");
    let ready = s.ask("Describe available operations");
    let names: Vec<_> = ready["body"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    // The box tool is not advertised to the provider; its schema and explicit-approval gate
    // stay available to compatibility callers through the catalog operation.
    assert!(!names.contains(&"narwhal_create_box"));
    assert!(names.contains(&"narwhal_model"));
    assert!(names.contains(&"narwhal_inspect"));
    let catalog = s.exchange(json!({"op":"catalog"})).unwrap();
    let find = |rows: &Value, key: &str, value: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|r| r[key] == value)
            .unwrap()
            .clone()
    };
    let tool = find(&catalog["tools"], "name", "narwhal_create_box");
    assert_eq!(tool["parameters"]["additionalProperties"], false);
    assert!(
        tool["description"]
            .as_str()
            .unwrap()
            .contains("never modifies selected objects")
    );
    let operation = find(&catalog["operations"]["operations"], "operation", "box");
    assert_eq!(operation["requires_explicit_ui_approval"], true);
    assert!(
        operation["scope"]
            .as_str()
            .unwrap()
            .contains("in_app_assistant_only")
    );
}

/// The accepted-review operations a trusted host sends for one call.
struct Review<'a> {
    s: &'a Session,
    holder: Value,
    call: &'a str,
    token: Value,
    action: Value,
    enabled: Value,
}
impl<'a> Review<'a> {
    fn stage(s: &'a Session, holder: &Value, call: &'a str) -> Self {
        let review = s
            .exchange(
                json!({"op":"stage_accepted_review","owner":holder,"call_id":call,
                "binding":s.binding(),"context":review_context()}),
            )
            .unwrap()["review"]
            .clone();
        Self {
            s,
            holder: holder.clone(),
            call,
            token: review["token"].clone(),
            action: review["action"].clone(),
            enabled: review["enabled"].clone(),
        }
    }
    fn decide(&self, allow: bool) -> Result<Value, Value> {
        self.s
            .exchange(json!({"op":"decide_accepted_review","token":self.token,
            "action":self.action,"binding":self.s.binding(),"current":review_context(),
            "allow":allow}))
    }
    fn consume(&self) -> Result<Value, Value> {
        self.s
            .exchange(json!({"op":"consume_accepted_review","token":self.token,
            "binding":self.s.binding(),"current":review_context()}))
    }
    fn publish(&self, outcome: &Value) -> Result<Value, Value> {
        self.s
            .exchange(json!({"op":"record_review_publication","token":self.token,
            "binding":self.s.binding(),"outcome":outcome}))
    }
    fn state(&self) -> Value {
        self.s
            .exchange(
                json!({"op":"accepted_review_state","owner":self.holder,"call_id":self.call,
                "binding":self.s.binding()}),
            )
            .unwrap()
    }
    fn result(&self) -> Value {
        self.s
            .exchange(
                json!({"op":"accepted_review_result","owner":self.holder,"call_id":self.call,
                "binding":self.s.binding()}),
            )
            .unwrap()["result"]
            .clone()
    }
}
fn cylinder(center: [i32; 3], radius: i32, height: i32) -> Value {
    json!({"center":center,"radius":radius,"height":height})
}

#[test]
fn revised_plan_constraints_retire_real_accepted_reviews_across_providers() {
    let mut cells = 0;
    for provider in PROVIDERS {
        for (name, original) in fixtures() {
            for change in ["dimension", "units", "questions"] {
                let label = format!("{provider} {name} {change}");
                let s = Session::with_primitive_fixtures(provider);
                let p = s.ask("deterministic plan revision fixture");
                let call = [("one", "narwhal_create_cylinder", cylinder([1, 2, 3], 4, 7))];
                assert_eq!(
                    s.finish(&p, "prior-answer-canary", &call)["status"],
                    "tool_calls"
                );
                let review = Review::stage(&s, &p["token"], "one");
                let ticket = s
                    .exchange(
                        json!({"op":"stage_plan_draft","binding":s.binding(),"plan":original}),
                    )
                    .unwrap()["ticket"]
                    .clone();
                let review_plan = || {
                    s.exchange(json!({"op":"review_plan_draft","binding":s.binding(),
                        "ticket":ticket,"accepted":true}))
                };
                let approved_plan = review_plan().unwrap();
                assert_eq!(approved_plan["plan_reviewed"], true, "{label}");
                assert_eq!(approved_plan["action_approval"], false, "{label}");
                assert_eq!(approved_plan["document_revision"], Value::Null, "{label}");
                assert!(
                    review.consume().is_err(),
                    "{label}: a reviewed plan approved an action"
                );
                review.decide(true).unwrap();
                let mut revised = original.clone();
                match (change, name) {
                    ("units", _) => revised["units"] = json!("Inches"),
                    ("questions", _) => {
                        revised["questions"] = json!([
                            "The new overall length conflicts with the old dimensions. Which should be retained?"
                        ]);
                    }
                    (_, "enclosure") => {
                        revised["steps"][0]["action"]["arguments"]["size"][0] = json!(30);
                    }
                    _ => {
                        let y = &mut revised["steps"][0]["action"]["arguments"]["points"][1][1];
                        *y = json!(y.as_i64().unwrap() + 2);
                    }
                }
                let result = s
                    .exchange(
                        json!({"op":"revise_plan_draft","binding":s.binding(),"ticket":ticket,
                        "plan":revised}),
                    )
                    .unwrap();
                let independent = match name {
                    "enclosure" => "cutter",
                    "dolphin" | "cover" => "section1",
                    _ => "",
                };
                let mut expected = strings(&original["steps"], "id");
                if change == "dimension" {
                    expected.retain(|id| *id != independent);
                }
                let mut invalidated: Vec<_> = result["invalidated_steps"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect();
                expected.sort();
                invalidated.sort();
                assert_eq!(invalidated, expected, "{label}");
                assert!(same(&result["plan"], &revised), "{label}");
                assert_eq!(result["ticket"]["revision"], 2, "{label}");
                assert_eq!(result["revision_kind"], "planning_draft_only", "{label}");
                assert_eq!(result["document_revision"], Value::Null, "{label}");
                assert_eq!(result["action_approval"], false, "{label}");
                assert_eq!(result["plan_reviewed"], false, "{label}");
                assert_eq!(result["outstanding_actions_abandoned"], true, "{label}");
                assert!(review.consume().is_err(), "{label}");
                assert_eq!(code(review_plan()), "stale_plan_revision", "{label}");
                let state = s.state();
                assert_eq!(state["pending_tool_count"], 0, "{label}");
                assert_eq!(
                    state["cad_state"]["current_geometry_verified"], false,
                    "{label}"
                );
                cells += 1;
            }
        }
    }
    assert_eq!(cells, 48);
}

#[test]
fn plan_revision_budget_is_bounded_and_invalid_revision_preserves_draft() {
    let s = Session::new(RESPONSES);
    let original = crate::workflow_plan_tests::dolphin_plan();
    let mut ticket = s
        .exchange(json!({"op":"stage_plan_draft","binding":s.binding(),"plan":original}))
        .unwrap()["ticket"]
        .clone();
    let revise = |ticket: &Value, plan: &Value| {
        s.exchange(
            json!({"op":"revise_plan_draft","binding":s.binding(),"ticket":ticket,"plan":plan}),
        )
    };
    let mut invalid = original.clone();
    invalid["steps"][0]["action"]["arguments"]["points"][0][0] = json!(1e9);
    assert_eq!(code(revise(&ticket, &invalid)), "invalid_plan_points");
    // The same ticket is still usable: failed validation did not increment it.
    for revision in 2..9 {
        let mut revised = original.clone();
        revised["questions"] = json!([format!("Confirm length revision {revision}?")]);
        let draft = revise(&ticket, &revised).unwrap();
        assert_eq!(draft["ticket"]["revision"], revision);
        assert_eq!(draft["action_approval"], false);
        ticket = draft["ticket"].clone();
    }
    assert_eq!(code(revise(&ticket, &original)), "plan_revision_limit");
    assert_eq!(s.state()["cad_state"]["current_geometry_verified"], false);
}

#[test]
fn publication_reports_cannot_precede_consumption_or_corrupt_sibling() {
    let mut cells = 0;
    for provider in PROVIDERS {
        for (outcome, reason) in [
            ("failed", "before_publication"),
            ("failed", "rolled_back"),
            ("unknown", "receipt_missing"),
            ("unknown", "publisher_disconnected"),
            ("unknown", "timeout"),
            ("unknown", "rollback_unconfirmed"),
            ("unknown", "receipt_mismatch"),
        ] {
            let label = format!("{provider} {outcome} {reason}");
            let s = Session::with_primitive_fixtures(provider);
            let turn = s.ask("synthetic publisher race matrix");
            let call = |name, x| (name, "narwhal_create_cylinder", cylinder([x, 0, 0], 2, 3));
            let reply = s.finish(
                &turn,
                "prior-answer-canary",
                &[call("first", 1), call("sibling", 20)],
            );
            assert_eq!(reply["status"], "tool_calls", "{label}");
            let owner = &turn["token"];
            let first = Review::stage(&s, owner, "first");
            let event = json!({"outcome":outcome,"reason":reason});
            assert!(
                first.publish(&event).is_err(),
                "{label}: published before consumption"
            );
            assert_eq!(first.state()["state"], "awaiting_human", "{label}");
            first.decide(true).unwrap();
            first.consume().unwrap();
            first.publish(&event).unwrap();
            let canonical = first.result();
            assert_eq!(canonical["is_error"], true, "{label}");
            assert_eq!(canonical["output"]["retry_allowed"], false, "{label}");
            assert_eq!(canonical["output"]["outcome"], outcome, "{label}");
            let sibling = Review::stage(&s, owner, "sibling");
            let callbacks: [&dyn Fn() -> Result<Value, Value>; 3] =
                [&|| first.publish(&event), &|| first.decide(true), &|| {
                    first.consume()
                }];
            for callback in callbacks {
                // A late duplicate may be acknowledged or refused, never change either review.
                let _ = callback();
                assert_eq!(sibling.state()["state"], "awaiting_human", "{label}");
                assert_eq!(first.result(), canonical, "{label}");
            }
            sibling.decide(false).unwrap();
            let second = sibling.result();
            assert_eq!(second["output"]["review_state"], "denied", "{label}");
            s.results(owner, json!([canonical, second])).unwrap();
            assert_eq!(s.state()["cad_state"]["current_geometry_verified"], false);
            cells += 1;
        }
    }
    assert_eq!(cells, 28);
}

fn resident_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|line| line.split_whitespace().next()?.parse().ok())
        .unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn ninety_six_disposals_plateau_in_one_native_process() {
    if !isolated(
        "workflow_review_tests::ninety_six_disposals_plateau_in_one_native_process",
        &[],
    ) {
        return;
    }
    let mut samples = Vec::new();
    let mut last_handle = 0;
    for index in 0..96 {
        let provider = PROVIDERS[index % PROVIDERS.len()];
        let mode = ["reject", "cancel", "expire"][index % 3];
        let mut s = Session::with_primitive_fixtures(provider);
        let handle = s.handle;
        assert_ne!(
            handle, last_handle,
            "closed handles must never alias a new owner"
        );
        last_handle = handle;
        let p = s.ask("finite local lifecycle fixture");
        let calls = [(
            "review",
            "narwhal_create_cylinder",
            cylinder([1, 2, 3], 4, 7),
        )];
        assert_eq!(s.finish(&p, "", &calls)["status"], "tool_calls");
        let review = Review::stage(&s, &p["token"], "review");
        assert_eq!(review.enabled, false);
        assert_eq!(review.state()["retained_reviews"], 1);
        if mode == "cancel" {
            s.cancel();
            assert_eq!(s.finish(&p, "forged late success", &[])["status"], "stale");
            let fresh = s.ask("fresh only");
            assert!(!fresh["body"].to_string().contains("forged late success"));
            assert_eq!(s.finish(&fresh, "fixture done", &[])["status"], "completed");
        } else {
            if mode == "expire" {
                s.advance_review_clock(300_001);
            } else {
                review.decide(false).unwrap();
            }
            let result = review.result();
            let output = &result["output"];
            assert_eq!(
                output["review_state"],
                if mode == "expire" {
                    "expired"
                } else {
                    "denied"
                }
            );
            assert_eq!(output["created"], false);
            assert_eq!(output["provenance"]["source"], "native_review_resolution");
            s.results(&p["token"], json!([result])).unwrap();
            assert!(s.results(&p["token"], json!([result])).is_err());
            let continuation = s.resume();
            assert!(
                continuation["body"]
                    .to_string()
                    .contains("native_review_resolution")
            );
            assert_eq!(
                s.finish(&continuation, "fixture done", &[])["status"],
                "completed"
            );
        }
        let state = s.state();
        assert_eq!(state["pending_tool_count"], 0);
        assert_eq!(state["request_pending"], false);
        assert!(state["history_items"].as_u64().unwrap() <= 8);
        assert_eq!(state["cad_state"]["current_geometry_verified"], false);
        s.close();
        assert_eq!(code(rpc(handle, &json!({"op":"state"}))), "unknown_session");
        samples.push(resident_kib());
    }
    // Declared allocator allowance: after 32 warm-up cycles the last 64 samples stay within
    // 4 MiB of each other, and the process below 64 MiB.
    let (low, high) = (
        samples[32..].iter().min().unwrap(),
        samples[32..].iter().max().unwrap(),
    );
    assert!(high - low <= 4096, "{samples:?}");
    assert!(*samples.iter().max().unwrap() <= 65536, "{samples:?}");
}
