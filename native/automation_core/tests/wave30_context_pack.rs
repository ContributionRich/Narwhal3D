//! Issue #640: user-scoped context packs with deterministic budgets and provenance.
//!
//! Builds a deterministic context pack over explicitly requested object UUIDs and
//! read kinds. Mandatory identity (object id + scalar facts) is retained before
//! optional detail; ordering follows the requested UUID sequence (never hash-map
//! iteration); stale/mixed revisions refuse; selection/layer context appears only
//! when opted in.
//!
//! Public Conversation API only; deterministic fixtures; no host, geometry,
//! mocks, replay execution, or global budget changes.

use narwhal_automation::context_pack::{
    ContextPack, ContextPackRequest, Detail, ObjectRead, PackError, PackedObject, ReadKind, build,
};
use narwhal_automation::conversation::{Binding, Config, Conversation, Token};
use narwhal_automation::provider::Provider;
use serde_json::{Value, json};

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
        "description": "a longer descriptive identity string to consume bytes",
        "created_by": "user", "modified": false, "tags": ["a", "b", "c"]})
}

fn detail_facts() -> Value {
    json!({"nurbs": {"degree": 3, "closed": true,
        "points": [[0.,0.,0.,1.],[10.,0.,0.,1.],[20.,0.,0.,1.],[30.,0.,0.,1.],
                   [40.,0.,0.,1.],[50.,0.,0.,1.],[60.,0.,0.,1.],[70.,0.,0.,1.]],
        "knots": [0.,0.,0.,0.,1.,1.,1.,1.]},
        "bounds": [[-10.,-10.,-10.],[10.,10.,10.]],
        "profile_usable": true, "curvature_max": 0.5, "curve_length": 70.710678})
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
        revision_tag: Some("rev-1".to_string()),
    }
}

fn object_ids(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| format!("00000000-0000-0000-0000-00000000000{i}"))
        .collect()
}

// ---------------------------------------------------------------------------
// Pure builder acceptance criteria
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
    // Mandatory identity retained for every requested object.
    for (i, obj) in pack.objects.iter().enumerate() {
        assert_eq!(obj.object_id, object_ids(4)[i]);
        assert_eq!(obj.scalar_facts["name"], format!("obj{i}"));
        assert_eq!(obj.revision_tag.as_deref(), Some("rev-1"));
    }
    // Optional curve detail evicted and marked explicitly, not silently dropped.
    assert_eq!(pack.omitted_detail.len(), 4);
    for obj in &pack.objects {
        assert_eq!(
            obj.detail,
            Detail::Unavailable {
                reason: "budget_exceeded".to_string(),
            }
        );
    }
    // Ordering follows the requested UUID sequence, never hash-map iteration.
    assert_eq!(
        pack.objects
            .iter()
            .map(|o| o.object_id.clone())
            .collect::<Vec<_>>(),
        object_ids(4)
    );
    assert!(!pack.truncated);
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
    assert!(pack.context.is_some());
    let ctx = pack.context.as_ref().unwrap().as_object().unwrap();
    assert!(ctx.contains_key("selection"));
    assert!(!ctx.contains_key("layer"));

    // Opted-in flag without the matching read kind: no context block.
    let mut req = pack_request(reads, 2048);
    req.include_selection = true;
    assert!(build(&req).unwrap().context.is_none());
}

#[test]
fn stale_revision_refuses_rather_than_composite() {
    // A read missing its revision tag when one is expected is stale.
    let mut reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
    reads[0].revision_tag = None;
    let req = pack_request(reads, 2048);
    assert_eq!(build(&req), Err(PackError::StaleDocument));
}

#[test]
fn mixed_revisions_refuse_rather_than_composite() {
    // Reads carrying different revision tags are mixed.
    let mut reads: Vec<ObjectRead> = object_ids(2)
        .iter()
        .enumerate()
        .map(|(i, id)| read(id, &format!("obj{i}")))
        .collect();
    reads[1].revision_tag = Some("rev-9".to_string());
    assert_eq!(
        build(&pack_request(reads, 2048)),
        Err(PackError::MixedRevisions)
    );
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

// ---------------------------------------------------------------------------
// RED / GREEN mutation discipline
// ---------------------------------------------------------------------------

/// Mutant: optional-detail insertion evicts a required object identity to make
/// room, instead of evicting detail. The correct builder must never do this.
fn build_mutant_evicts_mandatory(reads: &[ObjectRead], budget: usize) -> ContextPack {
    let request = pack_request(reads.to_vec(), budget);
    let mut consumed = 0usize;
    let mut objects = Vec::new();
    for read in &request.reads {
        if read.unavailable.is_some() {
            continue;
        }
        let identity_len = entry_len_for_test(
            &read.object_id,
            &read.scalar_facts,
            read.revision_tag.as_deref(),
        );
        let detail_len = read.detail_facts.as_ref().map_or(0, |d| {
            serde_json::to_vec(&json!({"status":"available","value":d}))
                .unwrap()
                .len()
                + 12
        });
        // BUG: to insert optional detail, drop the required identity when the
        // combined record would exceed the budget, rather than keeping the
        // identity and omitting the detail.
        if consumed + identity_len + detail_len > budget {
            continue;
        }
        consumed += identity_len + detail_len;
        objects.push(PackedObject {
            object_id: read.object_id.clone(),
            scalar_facts: read.scalar_facts.clone(),
            revision_tag: read.revision_tag.clone(),
            detail: Detail::Available {
                value: read.detail_facts.clone().unwrap_or(Value::Null),
            },
        });
    }
    ContextPack {
        object_ids: request.reads.iter().map(|r| r.object_id.clone()).collect(),
        objects,
        unavailable: Vec::new(),
        omitted_detail: Vec::new(),
        budget_bytes: budget,
        consumed_bytes: consumed,
        truncated: false,
        context: None,
    }
}

fn entry_len_for_test(object_id: &str, scalar_facts: &Value, revision_tag: Option<&str>) -> usize {
    let vec = |v: &Value| serde_json::to_vec(v).unwrap().len();
    let mut size = 2usize;
    size += vec(&json!(object_id)) + 13;
    size += vec(scalar_facts) + 17;
    if let Some(tag) = revision_tag {
        size += vec(&json!(tag)) + 16;
    }
    size
}

#[test]
fn mutant_evicting_required_identity_goes_red() {
    // 2 KiB budget holds the 4 mandatory identities but not their optional detail.
    let reads: Vec<ObjectRead> = object_ids(4)
        .iter()
        .enumerate()
        .map(|(i, id)| read(id, &format!("obj{i}")))
        .collect();
    let mutant = build_mutant_evicts_mandatory(&reads, 2048);
    // RED: the mutant drops required object identities to make room for detail.
    assert!(
        mutant.objects.len() < 4,
        "mutant must drop a required identity"
    );
    // GREEN: the real builder keeps all four identities and omits detail explicitly.
    let pack = build(&pack_request(reads, 2048)).unwrap();
    assert_eq!(pack.objects.len(), 4);
    assert_eq!(pack.omitted_detail.len(), 4);
    assert!(!pack.truncated);
}

#[test]
fn no_silent_truncation_of_required_constraints() {
    let reads: Vec<ObjectRead> = object_ids(4)
        .iter()
        .enumerate()
        .map(|(i, id)| read(id, &format!("obj{i}")))
        .collect();
    // Every requested id is present in object_ids even when detail is omitted:
    // nothing required is silently truncated.
    let pack = build(&pack_request(reads, 2048)).unwrap();
    assert_eq!(pack.object_ids.len(), 4);
    assert_eq!(pack.objects.len(), 4);
    assert!(pack.omitted_detail.len() == 4 || pack.consumed_bytes <= pack.budget_bytes);
}

// ---------------------------------------------------------------------------
// Strict invalid / unknown fields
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
}

// ---------------------------------------------------------------------------
// Conversation resolve_call route (narrow production call site)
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

#[test]
fn resolve_call_returns_context_pack_kind_with_built_pack() {
    let mut c = Conversation::new(1, binding()).unwrap();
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
    let args = json!({"reads":[{"object_id":"00000000-0000-0000-0000-000000000001",
        "scalar_facts":{"name":"obj1"}}],"budget_bytes":2048,"read_kinds":["scalar","curve_detail"]});
    c.complete(
        token.clone(),
        binding().clone(),
        Some(raw_context_pack("cp1", args)),
        None,
    );
    let outcome = c.resolve_call(&token, binding().clone(), "cp1").unwrap();
    assert_eq!(outcome["kind"], "context_pack");
    assert_eq!(outcome["pack"]["objects"].as_array().unwrap().len(), 1);
    assert_eq!(
        outcome["pack"]["object_ids"][0],
        "00000000-0000-0000-0000-000000000001"
    );
}

#[test]
fn resolve_call_budget_too_small_refuses() {
    let mut c = Conversation::new(1, binding()).unwrap();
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
    let args = json!({"reads":[{"object_id":"00000000-0000-0000-0000-000000000001",
        "scalar_facts":{"name":"obj1"}}],"budget_bytes":10});
    c.complete(
        token.clone(),
        binding().clone(),
        Some(raw_context_pack("cp1", args)),
        None,
    );
    let outcome = c.resolve_call(&token, binding().clone(), "cp1");
    assert_eq!(outcome.unwrap_err(), "context_pack_budget_too_small");
}

#[test]
fn resolve_call_stale_document_refuses() {
    let mut c = Conversation::new(1, binding()).unwrap();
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
    let args = json!({"reads":[{"object_id":"00000000-0000-0000-0000-000000000001",
        "scalar_facts":{"name":"obj1"},"revision_tag":null}],"budget_bytes":2048,
        "revision_tag":"rev-1","read_kinds":["scalar"]});
    c.complete(
        token.clone(),
        binding().clone(),
        Some(raw_context_pack("cp1", args)),
        None,
    );
    let outcome = c.resolve_call(&token, binding().clone(), "cp1");
    assert_eq!(outcome.unwrap_err(), "context_pack_stale_document");
}

#[test]
fn resolve_call_unknown_call_id_refuses() {
    let mut c = Conversation::new(1, binding()).unwrap();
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
    let args = json!({"reads":[{"object_id":"00000000-0000-0000-0000-000000000001",
        "scalar_facts":{"name":"obj1"}}],"budget_bytes":2048});
    c.complete(
        token.clone(),
        binding().clone(),
        Some(raw_context_pack("cp1", args)),
        None,
    );
    let outcome = c.resolve_call(&token, binding().clone(), "nope");
    assert_eq!(outcome.unwrap_err(), "unknown_call");
}

#[test]
fn resolve_call_stale_token_refuses() {
    let mut c = Conversation::new(1, binding()).unwrap();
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
    let args = json!({"reads":[{"object_id":"00000000-0000-0000-0000-000000000001",
        "scalar_facts":{"name":"obj1"}}],"budget_bytes":2048});
    c.complete(
        token.clone(),
        binding().clone(),
        Some(raw_context_pack("cp1", args)),
        None,
    );
    let stale = Token {
        conversation: 999,
        generation: 1,
        request: 1,
    };
    let outcome = c.resolve_call(&stale, binding().clone(), "cp1");
    assert_eq!(outcome.unwrap_err(), "stale");
}
