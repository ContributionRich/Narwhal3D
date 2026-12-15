//! Issue #640: user-scoped context packs with deterministic budgets and provenance.
//!
//! Trust boundary under test: the provider/MCP-facing tool accepts a
//! selection only (object_ids / read_kinds / budget_bytes / opt-ins). Facts
//! and revision tags are host-gathered trusted observations; a provider
//! supplying `scalar_facts`/`detail_facts`/`revision_tag` is rejected and
//! never reaches the builder. The host-only native op builds the exact
//! bounded pack from SDK reads bracketed by a local document fingerprint.

use narwhal_automation::catalog;
use narwhal_automation::context_pack::{
    ContextPackRequest, ContextPackSelection, Detail, ObjectRead, PackError, ReadKind, build,
};
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::provider::{Provider, ToolCall};
use serde_json::{Map, Value, json};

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
        document_context: "doc".into(),
        allow_reads: true,
    }
}

fn scalar_facts(name: &str) -> Value {
    json!({"name": name, "layer": "00000000-0000-0000-0000-000000000001",
        "color": [255, 0, 0], "visible": true, "storage_type": "Curve",
        "description": "a descriptive identity string",
        "created_by": "user", "modified": false, "tags": ["a", "b", "c"]})
}

fn detail_facts() -> Value {
    // >=1024-byte optional detail per the #640 fixture: 2048 bytes keeps the
    // four mandatory identities and evicts every such detail explicitly.
    json!({"nurbs": {"degree": 3, "closed": true,
        "points": [[0.,0.,0.,1.],[10.,0.,0.,1.],[20.,0.,0.,1.],[30.,0.,0.,1.],
                   [40.,0.,0.,1.],[50.,0.,0.,1.],[60.,0.,0.,1.],[70.,0.,0.,1.]],
        "knots": [0.,0.,0.,0.,1.,1.,1.,1.]},
        "bounds": [[-10.,-10.,-10.],[10.,10.,10.]],
        "profile_usable": true, "curvature_max": 0.5, "curve_length": 70.710678,
        "summary": "d".repeat(1024)})
}

fn read(object_id: &str, name: &str) -> ObjectRead {
    ObjectRead {
        object_id: object_id.to_string(),
        scalar_facts: scalar_facts(name),
        detail_facts: Some(detail_facts()),
        revision_tag: Some("rev-1".to_string()),
        unavailable: None,
    }
}

fn pack_request(reads: Vec<ObjectRead>, budget: usize) -> ContextPackRequest {
    ContextPackRequest {
        reads,
        read_kinds: vec![ReadKind::Scalar, ReadKind::CurveDetail],
        budget_bytes: budget,
        include_selection: false,
        include_layer: false,
        document_fingerprint_before: None,
        document_fingerprint_after: None,
        selection_facts: None,
        layer_facts: None,
    }
}

fn object_ids(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| format!("00000000-0000-0000-0000-00000000000{i}"))
        .collect()
}

fn serialized_len<T: serde::Serialize>(value: &T) -> usize {
    serde_json::to_vec(value).unwrap().len()
}

// ---------------------------------------------------------------------------
// Pure builder acceptance criteria (host-trusted reads)
// ---------------------------------------------------------------------------

#[test]
fn four_object_request_2kib_retains_ids_and_scalar_facts_marks_omitted_detail() {
    let reads: Vec<ObjectRead> = object_ids(4)
        .iter()
        .enumerate()
        .map(|(i, id)| read(id, &format!("obj{i}")))
        .collect();
    let pack = build(&pack_request(reads, 2048)).unwrap();
    assert_eq!(pack.object_ids.len(), 4);
    assert_eq!(pack.objects.len(), 4);
    assert_eq!(pack.budget_bytes, 2048);
    for (i, obj) in pack.objects.iter().enumerate() {
        assert_eq!(obj.object_id, object_ids(4)[i]);
        assert_eq!(obj.scalar_facts["name"], format!("obj{i}"));
        assert_eq!(obj.revision_tag.as_deref(), Some("rev-1"));
        assert_eq!(
            obj.detail,
            Detail::Unavailable {
                reason: "budget_exceeded".to_string(),
            }
        );
    }
    assert_eq!(pack.omitted_detail, object_ids(4));
    assert_eq!(
        pack.objects
            .iter()
            .map(|o| o.object_id.clone())
            .collect::<Vec<_>>(),
        object_ids(4)
    );
    assert!(!pack.truncated);
    // Exact budget: consumed_bytes is the real serialized length, in budget.
    assert_eq!(serialized_len(&pack), pack.consumed_bytes);
    assert!(pack.consumed_bytes <= pack.budget_bytes);
}

#[test]
fn ordering_stable_under_reverse_requested_sequence() {
    let mut reads: Vec<ObjectRead> = object_ids(4)
        .iter()
        .enumerate()
        .map(|(i, id)| read(id, &format!("obj{i}")))
        .collect();
    reads.reverse();
    let pack = build(&pack_request(reads, 2048)).unwrap();
    assert_eq!(
        pack.objects
            .iter()
            .map(|o| o.object_id.clone())
            .collect::<Vec<_>>(),
        object_ids(4).into_iter().rev().collect::<Vec<_>>()
    );
}

#[test]
fn budget_too_small_for_mandatory_identity_refuses() {
    let reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
    assert_eq!(
        build(&pack_request(reads.clone(), 10)),
        Err(PackError::BudgetTooSmall)
    );
    assert_eq!(
        build(&pack_request(reads, 100)),
        Err(PackError::BudgetTooSmall)
    );
}

#[test]
fn detail_fits_when_budget_allows_no_omission() {
    let reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
    let pack = build(&pack_request(reads, 10_000)).unwrap();
    assert_eq!(pack.objects.len(), 1);
    assert!(matches!(pack.objects[0].detail, Detail::Available { .. }));
    assert!(pack.omitted_detail.is_empty());
    assert_eq!(serialized_len(&pack), pack.consumed_bytes);
}

#[test]
fn selection_and_layer_context_only_when_opted_in() {
    let reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];

    let mut req = pack_request(reads.clone(), 2048);
    req.include_selection = false;
    req.include_layer = false;
    assert!(build(&req).unwrap().context.is_none());

    let mut req = pack_request(reads.clone(), 2048);
    req.read_kinds = vec![ReadKind::Scalar, ReadKind::Selection];
    req.include_selection = true;
    let pack = build(&req).unwrap();
    let ctx = pack.context.as_ref().unwrap().as_object().unwrap();
    assert!(ctx.contains_key("selection"));
    assert!(!ctx.contains_key("layer"));
    // No host-gathered facts supplied: explicit unavailable, never fabricated.
    assert_eq!(ctx["selection"]["available"], false);
    assert_eq!(ctx["selection"]["reason"], "detail_not_available");
    assert_eq!(serialized_len(&pack), pack.consumed_bytes);

    // Host-gathered facts are used verbatim when opted in.
    let mut req = pack_request(reads.clone(), 2048);
    req.read_kinds = vec![ReadKind::Scalar, ReadKind::Selection];
    req.include_selection = true;
    req.selection_facts = Some(json!({"objects": [{"object_id": "x"}]}));
    let pack = build(&req).unwrap();
    assert_eq!(
        pack.context.as_ref().unwrap()["selection"]["objects"][0]["object_id"],
        "x"
    );

    // Opted-in flag without the matching read kind: no context block.
    let mut req = pack_request(reads, 2048);
    req.include_selection = true;
    assert!(build(&req).unwrap().context.is_none());
}

#[test]
fn unavailable_object_preserves_reason_and_is_not_packed() {
    let mut reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
    reads[0].unavailable = Some("object_not_found".to_string());
    reads[0].scalar_facts = Value::Null;
    let pack = build(&pack_request(reads, 2048)).unwrap();
    assert_eq!(pack.objects.len(), 0);
    assert_eq!(pack.unavailable.len(), 1);
    assert_eq!(
        pack.unavailable[0].object_id,
        "00000000-0000-0000-0000-000000000001"
    );
    assert_eq!(pack.unavailable[0].reason, "object_not_found");
    assert!(pack.omitted_detail.is_empty());
}

/// Pending regression `context_pack_exact_serialized_budget_and_distinct_object_tokens`:
/// per-object revision tokens are distinct host witnesses and must be
/// preserved, not equality-compared; the budget is the exact serialized
/// size (including a tiny detail smaller than the unavailable placeholder,
/// and a one-byte-below-mandatory refusal instead of an oversized pack).
#[test]
fn context_pack_exact_serialized_budget_and_distinct_object_tokens() {
    // Distinct per-object tokens: accepted and preserved verbatim.
    let mut reads: Vec<ObjectRead> = object_ids(4)
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let mut r = read(id, &format!("obj{i}"));
            r.revision_tag = Some(format!("obj-token-{i}"));
            r.detail_facts = Some(json!({"x": 1})); // tiny detail
            r
        })
        .collect();
    let req = pack_request(reads.clone(), 10_000);
    let pack = build(&req).unwrap();
    for (i, obj) in pack.objects.iter().enumerate() {
        assert_eq!(
            obj.revision_tag.as_deref(),
            Some(format!("obj-token-{i}").as_str())
        );
        assert_eq!(
            obj.detail,
            Detail::Available {
                value: json!({"x": 1})
            }
        );
    }
    assert_eq!(serialized_len(&pack), pack.consumed_bytes);

    // Exact-fit boundary for the tiny detail: at its exact consumed size it
    // is kept; one byte below, the result is either a refusal or an exact,
    // in-budget pack — never an oversized pack with truncated=true.
    reads
        .iter_mut()
        .for_each(|r| r.revision_tag = Some("t".to_string()));
    // 9999 keeps budget_bytes at 4 digits, matching the exact size below.
    let exact = build(&pack_request(reads.clone(), 9999))
        .unwrap()
        .consumed_bytes;
    let at_exact = build(&pack_request(reads.clone(), exact)).unwrap();
    assert_eq!(at_exact.consumed_bytes, exact);
    assert_eq!(serialized_len(&at_exact), exact);
    assert!(
        at_exact
            .objects
            .iter()
            .all(|o| matches!(o.detail, Detail::Available { .. }))
    );
    match build(&pack_request(reads.clone(), exact - 1)) {
        Ok(p) => {
            assert!(p.consumed_bytes <= p.budget_bytes);
            assert_eq!(serialized_len(&p), p.consumed_bytes);
            assert_eq!(p.objects.len(), 4);
        }
        Err(e) => assert_eq!(e, PackError::BudgetTooSmall),
    }

    // Mandatory-only exact boundary: one byte below the exact mandatory
    // serialized size refuses (no oversized return).
    let mut mandatory_reads = reads.clone();
    for r in &mut mandatory_reads {
        r.detail_facts = None;
    }
    let mut mreq = pack_request(mandatory_reads.clone(), 9999); // 4-digit budget field
    mreq.read_kinds = vec![ReadKind::Scalar];
    let mandatory = build(&mreq).unwrap();
    let m_exact = mandatory.consumed_bytes;
    mreq.budget_bytes = m_exact - 1;
    assert_eq!(build(&mreq), Err(PackError::BudgetTooSmall));
    mreq.budget_bytes = m_exact;
    let at_mandatory = build(&mreq).unwrap();
    assert_eq!(at_mandatory.consumed_bytes, m_exact);
}

/// Trusted local equality bracket: fingerprints captured by the host before
/// and after gathering must match; per-object tokens never substitute.
#[test]
fn fingerprint_bracket_mismatch_refuses_stale_and_one_sided_is_invalid() {
    let reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
    let mut req = pack_request(reads.clone(), 2048);
    req.document_fingerprint_before = Some("fp-before".to_string());
    req.document_fingerprint_after = Some("fp-after".to_string());
    assert_eq!(build(&req), Err(PackError::StaleDocument));

    let mut req = pack_request(reads.clone(), 2048);
    req.document_fingerprint_before = Some("fp".to_string());
    req.document_fingerprint_after = Some("fp".to_string());
    assert!(build(&req).is_ok());

    let mut req = pack_request(reads, 2048);
    req.document_fingerprint_before = Some("fp".to_string());
    assert_eq!(build(&req), Err(PackError::InvalidArguments));
}

// ---------------------------------------------------------------------------
// Real producer mutation discipline (no synthetic shadow builder)
// ---------------------------------------------------------------------------

/// Pending regression `mutate_real_context_pack_builder`: mutating the real
/// `context_pack::build` so optional-detail insertion evicts a required
/// object identity (instead of omitting the detail) makes this test RED;
/// restoring `build` makes it GREEN. Verified during development by patching
/// `build` to drop the last packed object on detail overflow, running this
/// target (RED: 4 identities required), then restoring (GREEN).
#[test]
fn real_builder_retains_mandatory_identities_under_detail_pressure() {
    let reads: Vec<ObjectRead> = object_ids(4)
        .iter()
        .enumerate()
        .map(|(i, id)| read(id, &format!("obj{i}")))
        .collect();
    let pack = build(&pack_request(reads, 2048)).unwrap();
    assert_eq!(
        pack.objects.len(),
        4,
        "required identities must never be evicted for detail"
    );
    assert_eq!(pack.object_ids, object_ids(4));
    assert_eq!(pack.omitted_detail.len(), 4);
    assert!(!pack.truncated);
    assert_eq!(serialized_len(&pack), pack.consumed_bytes);
}

#[test]
fn no_silent_truncation_of_required_constraints() {
    let reads: Vec<ObjectRead> = object_ids(4)
        .iter()
        .enumerate()
        .map(|(i, id)| read(id, &format!("obj{i}")))
        .collect();
    let pack = build(&pack_request(reads, 2048)).unwrap();
    assert_eq!(pack.object_ids.len(), 4);
    assert_eq!(pack.objects.len(), 4);
    assert_eq!(pack.omitted_detail.len(), 4);
    assert_eq!(serialized_len(&pack), pack.consumed_bytes);
}

// ---------------------------------------------------------------------------
// Strict invalid / unknown fields, provider forgery
// ---------------------------------------------------------------------------

#[test]
fn unknown_fields_and_bad_uuids_are_rejected() {
    let raw: Value = serde_json::from_str(r#"{"reads":[{"object_id":"00000000-0000-0000-0000-000000000001","scalar_facts":{"name":"x"}}],"budget_bytes":2048,"nope":1}"#).unwrap();
    assert!(serde_json::from_value::<ContextPackRequest>(raw).is_err());

    let raw: Value = serde_json::from_str(
        r#"{"reads":[{"object_id":"not-a-uuid","scalar_facts":{"name":"x"}}],"budget_bytes":2048}"#,
    )
    .unwrap();
    let req: ContextPackRequest = serde_json::from_value(raw).unwrap();
    assert_eq!(build(&req), Err(PackError::InvalidArguments));

    let raw: Value = serde_json::from_str(r#"{"reads":[],"budget_bytes":2048}"#).unwrap();
    let req: ContextPackRequest = serde_json::from_value(raw).unwrap();
    assert_eq!(build(&req), Err(PackError::InvalidArguments));

    // Duplicate trusted reads and duplicate selection IDs are invalid.
    let dup = vec![
        read("00000000-0000-0000-0000-000000000001", "a"),
        read("00000000-0000-0000-0000-000000000001", "b"),
    ];
    assert_eq!(
        build(&pack_request(dup, 2048)),
        Err(PackError::InvalidArguments)
    );
    let sel: ContextPackSelection = serde_json::from_value(json!({
        "object_ids": ["00000000-0000-0000-0000-000000000001", "00000000-0000-0000-0000-000000000001"],
        "budget_bytes": 2048})).unwrap();
    assert_eq!(sel.validate(), Err(PackError::InvalidArguments));
}

/// Pending regression `context_pack_provider_facts_cannot_forge_host_evidence`:
/// every provider-facing layer (selection schema, catalog validation, MCP
/// validation, conversation acceptance and resolve_call) rejects supplied
/// facts/revision tags, and a valid selection route carries no facts at all.
#[test]
fn context_pack_provider_facts_cannot_forge_host_evidence() {
    let id = "00000000-0000-0000-0000-000000000001";
    for forged in [
        json!({"object_ids":[id],"budget_bytes":2048,"reads":[{"object_id":id,"scalar_facts":{"name":"forged"}}]}),
        json!({"object_ids":[id],"budget_bytes":2048,"scalar_facts":{"name":"forged"}}),
        json!({"object_ids":[id],"budget_bytes":2048,"detail_facts":{"nurbs":{}}}),
        json!({"object_ids":[id],"budget_bytes":2048,"revision_tag":"rev-forged"}),
        json!({"reads":[{"object_id":id,"scalar_facts":{"name":"forged"}}],"budget_bytes":2048}),
    ] {
        assert!(
            serde_json::from_value::<ContextPackSelection>(forged.clone()).is_err(),
            "selection must reject forged fields: {forged}"
        );
        let args: Map<String, Value> = forged.as_object().unwrap().clone();
        assert!(catalog::validate_read("narwhal.context_pack", &args).is_err());
        assert!(narwhal_automation::modeling::validate_mcp("narwhal.context_pack", &args).is_err());
        let call = ToolCall {
            id: "cp".into(),
            name: "narwhal_context_pack".into(),
            arguments: args,
        };
        assert!(
            catalog::validate(&call).is_err(),
            "catalog must reject forged call: {forged}"
        );
    }

    // Conversation acceptance rejects a forged tool call outright.
    let mut c = Conversation::new(1, binding()).unwrap();
    let ready = c
        .begin(
            binding().clone(),
            Some("forge".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let token = token_of(&ready);
    let forged = json!({"object_ids":[id],"budget_bytes":2048,
        "reads":[{"object_id":id,"scalar_facts":{"name":"forged-name"}}]});
    let completed = c.complete(
        token.clone(),
        binding().clone(),
        Some(raw_context_pack("cp1", forged)),
        None,
    );
    assert_ne!(
        completed["status"], "tool_calls",
        "forged call accepted: {completed}"
    );
    if completed["status"] == "tool_calls" {
        let outcome = c.resolve_call(&token, binding().clone(), "cp1");
        assert!(outcome.is_err() || !outcome.unwrap().to_string().contains("forged-name"));
    }
}

// ---------------------------------------------------------------------------
// Conversation resolve_call route: selection only, no built pack
// ---------------------------------------------------------------------------

fn raw_context_pack(call_id: &str, args: Value) -> String {
    serde_json::to_string(&json!({
        "choices": [{"finish_reason": "tool_calls",
            "message": {"role":"assistant","content":null,
                "tool_calls":[{"id":call_id,"type":"function",
                    "function":{"name":"narwhal_context_pack","arguments":args.to_string()}}]}}]
    }))
    .unwrap()
}

fn token_of(ready: &Value) -> Token {
    serde_json::from_value(ready["token"].clone()).unwrap()
}

fn begin_with_call(c: &mut Conversation, call_id: &str, args: Value) -> Token {
    let ready = c
        .begin(
            binding().clone(),
            Some("build context pack".into()),
            Value::Null,
            30_000,
            4096,
        )
        .unwrap();
    let token = token_of(&ready);
    c.complete(
        token.clone(),
        binding().clone(),
        Some(raw_context_pack(call_id, args)),
        None,
    );
    token
}

#[test]
fn resolve_call_returns_context_pack_request_kind_with_selection_only() {
    let mut c = Conversation::new(1, binding()).unwrap();
    let id = "00000000-0000-0000-0000-000000000001";
    let token = begin_with_call(
        &mut c,
        "cp1",
        json!({
        "object_ids":[id], "budget_bytes":2048, "read_kinds":["scalar","curve_detail"]}),
    );
    let outcome = c.resolve_call(&token, binding().clone(), "cp1").unwrap();
    assert_eq!(outcome["kind"], "context_pack_request");
    assert_eq!(outcome["arguments"]["object_ids"], json!([id]));
    assert_eq!(outcome["arguments"]["budget_bytes"], 2048);
    let text = outcome.to_string();
    assert!(
        !text.contains("scalar_facts"),
        "no facts may travel the provider route: {text}"
    );
    assert!(
        !text.contains("\"pack\""),
        "resolve_call must not build a pack: {text}"
    );
}

#[test]
fn resolve_call_budget_too_small_refuses() {
    // Selection validation names the budget refusal...
    let sel: ContextPackSelection = serde_json::from_value(json!({
        "object_ids":["00000000-0000-0000-0000-000000000001"], "budget_bytes":10}))
    .unwrap();
    assert_eq!(sel.validate(), Err(PackError::BudgetTooSmall));
    // ...and conversation acceptance rejects the under-budget call.
    let mut c = Conversation::new(1, binding()).unwrap();
    let completed = {
        let ready = c
            .begin(
                binding().clone(),
                Some("x".into()),
                Value::Null,
                30_000,
                4096,
            )
            .unwrap();
        let token = token_of(&ready);
        c.complete(
            token,
            binding().clone(),
            Some(raw_context_pack(
                "cp1",
                json!({
            "object_ids":["00000000-0000-0000-0000-000000000001"], "budget_bytes":10}),
            )),
            None,
        )
    };
    assert_ne!(completed["status"], "tool_calls", "{completed}");
}

#[test]
fn resolve_call_unknown_call_id_refuses() {
    let mut c = Conversation::new(1, binding()).unwrap();
    let token = begin_with_call(
        &mut c,
        "cp1",
        json!({
        "object_ids":["00000000-0000-0000-0000-000000000001"], "budget_bytes":2048}),
    );
    let outcome = c.resolve_call(&token, binding().clone(), "nope");
    assert_eq!(outcome.unwrap_err(), "unknown_call");
}

#[test]
fn resolve_call_stale_token_refuses() {
    let mut c = Conversation::new(1, binding()).unwrap();
    let token = begin_with_call(
        &mut c,
        "cp1",
        json!({
        "object_ids":["00000000-0000-0000-0000-000000000001"], "budget_bytes":2048}),
    );
    let stale = Token {
        conversation: 999,
        generation: 1,
        request: 1,
    };
    let outcome = c.resolve_call(&stale, binding().clone(), "cp1");
    assert_eq!(outcome.unwrap_err(), "stale");
    let _ = token;
}

/// Pending regression `context_pack_both_consumers_return_bounded_native_pack`
/// (Rust plumbing half; the Python half is the Blender-host test
/// `test_context_pack_both_consumers_return_bounded_native_pack` in
/// `spike/test_ai_modeling_host.py`): both consumer entry points validate
/// the same selection, then host-gathered reads assemble through the real
/// builder into an exact bounded pack.
#[test]
fn context_pack_both_consumers_return_bounded_native_pack() {
    let ids = object_ids(4);
    let selection_value = json!({"object_ids": ids, "budget_bytes": 2048,
        "read_kinds": ["scalar", "curve_detail"]});

    // MCP consumer entry: modeling MCP validation accepts the selection
    // schema and rejects fact-carrying variants.
    let args = selection_value.as_object().unwrap();
    assert!(narwhal_automation::modeling::validate_mcp("narwhal.context_pack", args).is_ok());
    assert_eq!(
        narwhal_automation::modeling::mcp_schema("narwhal.context_pack"),
        catalog::schema("narwhal.context_pack")
    );

    // In-app consumer entry: resolve_call yields the selection request.
    let mut c = Conversation::new(1, binding()).unwrap();
    let token = begin_with_call(&mut c, "cp1", selection_value.clone());
    let outcome = c.resolve_call(&token, binding().clone(), "cp1").unwrap();
    assert_eq!(outcome["kind"], "context_pack_request");

    // Both consumers then gather trusted reads for exactly outcome IDs and
    // call the host builder (build_context_pack op): exact bounded pack.
    let gathered: Vec<ObjectRead> = outcome["arguments"]["object_ids"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, id)| read(id.as_str().unwrap(), &format!("obj{i}")))
        .collect();
    let mut req = pack_request(gathered.clone(), 2048);
    req.document_fingerprint_before = Some("host-fp".to_string());
    req.document_fingerprint_after = Some("host-fp".to_string());
    let pack = build(&req).unwrap();
    assert_eq!(pack.object_ids, ids);
    assert_eq!(pack.objects.len(), 4);
    assert_eq!(pack.omitted_detail.len(), 4);
    assert_eq!(serialized_len(&pack), pack.consumed_bytes);
    assert!(pack.consumed_bytes <= 2048);

    // Forged facts are refused at both consumers' native entry points (MCP
    // validation and the in-app catalog/conversation path) before gathering.
    let forged = json!({"object_ids": ids, "budget_bytes": 2048,
        "scalar_facts": {"name": "forged"}});
    let forged_args = forged.as_object().unwrap();
    assert!(
        narwhal_automation::modeling::validate_mcp("narwhal.context_pack", forged_args).is_err()
    );
    assert!(catalog::validate_read("narwhal.context_pack", forged_args).is_err());
    let forged_call = ToolCall {
        id: "cp-forge".into(),
        name: "narwhal_context_pack".into(),
        arguments: forged_args.clone(),
    };
    assert!(catalog::validate(&forged_call).is_err());

    // Unavailable gathered objects are reported, not packed or dropped.
    let mut gathered_with_gap = gathered;
    gathered_with_gap[0].unavailable = Some("object_not_found".to_string());
    gathered_with_gap[0].scalar_facts = Value::Null;
    gathered_with_gap[0].detail_facts = None;
    let mut gap_req = pack_request(gathered_with_gap, 2048);
    gap_req.document_fingerprint_before = Some("host-fp".to_string());
    gap_req.document_fingerprint_after = Some("host-fp".to_string());
    let gap_pack = build(&gap_req).unwrap();
    assert_eq!(gap_pack.object_ids, ids);
    assert_eq!(gap_pack.objects.len(), 3);
    assert_eq!(gap_pack.unavailable.len(), 1);
    assert_eq!(gap_pack.unavailable[0].object_id, ids[0]);
    assert_eq!(gap_pack.unavailable[0].reason, "object_not_found");

    // A document change during gathering (fingerprint bracket mismatch)
    // refuses the composite as stale instead of building a mixed pack.
    let mut stale_req = pack_request(
        object_ids(4)
            .iter()
            .enumerate()
            .map(|(i, id)| read(id, &format!("obj{i}")))
            .collect(),
        2048,
    );
    stale_req.document_fingerprint_before = Some("fp-before".to_string());
    stale_req.document_fingerprint_after = Some("fp-after".to_string());
    assert_eq!(build(&stale_req), Err(PackError::StaleDocument));
}
