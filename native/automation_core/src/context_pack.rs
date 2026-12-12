//! Deterministic context pack builder over explicitly requested object UUIDs
//! and read kinds.
//!
//! Mandatory identity (object id + scalar facts) is retained before optional
//! detail. Ordering follows the requested UUID sequence; hash-map iteration is
//! never used, so output ordering is stable across builds. Stale or mixed
//! revision tags refuse rather than producing an authoritative composite. The
//! byte budget bounds the pack; optional detail is evicted first and its
//! omission is recorded explicitly, never silently truncated.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Hard ceiling on the number of objects a single pack may reference.
pub const MAX_OBJECTS: usize = 64;
/// Hard ceiling on the number of read kinds in one request.
pub const MAX_READ_KINDS: usize = 8;
/// Smallest budget that can hold one mandatory identity record.
const MIN_BUDGET: usize = 64;
/// Fixed structural JSON overhead of the pack envelope (keys and empty
/// containers), excluding per-object payload bytes. Conservative: a few bytes
/// slack are reserved for the consumed_bytes field's digit width.
const SHELL_OVERHEAD: usize = 220;

/// Read kinds a context pack may include. Scalar facts are mandatory identity;
/// everything else is optional detail subject to the byte budget.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReadKind {
    Scalar,
    CurveDetail,
    Selection,
    Layer,
}

/// One explicitly requested object's raw read result from the host/reader.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectRead {
    pub object_id: String,
    /// Scalar identity facts (name, layer, color, visibility, storage type).
    /// Mandatory; must fit in the budget or the whole pack is refused.
    pub scalar_facts: Value,
    /// Optional curve/detail facts (NURBS, bounds, profile usability). Evicted
    /// first under budget; omission is recorded explicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_facts: Option<Value>,
    /// Host/content revision tag observed when read. Mixed or stale tags refuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_tag: Option<String>,
    /// Why this object could not be read, if unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

/// Bounded context pack assembly request.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextPackRequest {
    /// Explicitly requested object UUIDs, in the requested order.
    pub reads: Vec<ObjectRead>,
    #[serde(default)]
    pub read_kinds: Vec<ReadKind>,
    pub budget_bytes: usize,
    #[serde(default)]
    pub include_selection: bool,
    #[serde(default)]
    pub include_layer: bool,
    /// Expected document/content revision tag. Mixed or stale tags refuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_tag: Option<String>,
}

/// Detail availability after budget eviction.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "status", content = "value")]
#[serde(deny_unknown_fields)]
pub enum Detail {
    Available { value: Value },
    Unavailable { reason: String },
}

/// One packed object, in requested order.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PackedObject {
    pub object_id: String,
    pub scalar_facts: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_tag: Option<String>,
    pub detail: Detail,
}

/// One unavailable object, with its reason preserved.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PackedUnavailable {
    pub object_id: String,
    pub reason: String,
}

/// Bounded context pack assembly result.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ContextPack {
    pub object_ids: Vec<String>,
    pub objects: Vec<PackedObject>,
    pub unavailable: Vec<PackedUnavailable>,
    pub omitted_detail: Vec<String>,
    pub budget_bytes: usize,
    pub consumed_bytes: usize,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackError {
    InvalidArguments,
    BudgetTooSmall,
    StaleDocument,
    MixedRevisions,
}

fn value_len(value: &Value) -> usize {
    serde_json::to_vec(value).map_or(0, |b| b.len())
}

fn entry_len(
    object_id: &str,
    scalar_facts: &Value,
    revision_tag: Option<&str>,
    detail: Option<&Value>,
) -> usize {
    let mut size = 2usize; // { }
    size += value_len(&json!(object_id)) + 13; // "object_id":<v>,
    size += value_len(scalar_facts) + 17; // "scalar_facts":<v>,
    if let Some(tag) = revision_tag {
        size += value_len(&json!(tag)) + 16; // "revision_tag":<v>,
    }
    match detail {
        Some(v) => size += value_len(v) + 12, // "detail":<v>,
        None => size += 33, // "detail":{"status":"unavailable","reason":"budget_exceeded"},
    }
    size
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

/// Assemble a bounded, deterministic context pack from explicit object reads.
pub fn build(request: &ContextPackRequest) -> Result<ContextPack, PackError> {
    if request.reads.is_empty() || request.reads.len() > MAX_OBJECTS {
        return Err(PackError::InvalidArguments);
    }
    if request.read_kinds.len() > MAX_READ_KINDS {
        return Err(PackError::InvalidArguments);
    }
    if request.budget_bytes < MIN_BUDGET {
        return Err(PackError::BudgetTooSmall);
    }
    for read in &request.reads {
        if !is_uuid(&read.object_id) {
            return Err(PackError::InvalidArguments);
        }
        if read.unavailable.is_none() && read.scalar_facts.is_null() {
            return Err(PackError::InvalidArguments);
        }
    }
    let want_curve_detail = request
        .read_kinds
        .iter()
        .any(|k| matches!(k, ReadKind::CurveDetail));
    let want_selection = request
        .read_kinds
        .iter()
        .any(|k| matches!(k, ReadKind::Selection));
    let want_layer = request
        .read_kinds
        .iter()
        .any(|k| matches!(k, ReadKind::Layer));

    // Stale / mixed revision refusal: never build an authoritative composite
    // from disagreeing revisions.
    let mut seen_tag: Option<&str> = None;
    for read in &request.reads {
        if read.unavailable.is_some() {
            continue;
        }
        let tag = read.revision_tag.as_deref();
        if let Some(expected) = request.revision_tag.as_deref() {
            match tag {
                None => return Err(PackError::StaleDocument),
                Some(t) if t != expected => return Err(PackError::MixedRevisions),
                Some(_) => {}
            }
        } else if let Some(tag) = tag {
            match seen_tag {
                None => seen_tag = Some(tag),
                Some(prev) if prev != tag => return Err(PackError::MixedRevisions),
                Some(_) => {}
            }
        }
    }

    let object_ids: Vec<String> = request.reads.iter().map(|r| r.object_id.clone()).collect();

    // Mandatory identity first: every available object's object_id + scalar
    // facts (+ revision tag) must fit, or the pack is refused. No silent
    // truncation of required constraints.
    let mut mandatory_total = 0usize;
    for read in &request.reads {
        if read.unavailable.is_some() {
            continue;
        }
        mandatory_total += entry_len(
            &read.object_id,
            &read.scalar_facts,
            read.revision_tag.as_deref(),
            None,
        );
    }
    if mandatory_total > request.budget_bytes {
        return Err(PackError::BudgetTooSmall);
    }

    let mut consumed = SHELL_OVERHEAD + value_len(&json!(object_ids)) + mandatory_total;
    let mut objects: Vec<PackedObject> = Vec::with_capacity(request.reads.len());
    let mut unavailable: Vec<PackedUnavailable> = Vec::new();
    let mut omitted_detail: Vec<String> = Vec::new();
    let mut truncated = false;

    for read in &request.reads {
        if let Some(reason) = &read.unavailable {
            unavailable.push(PackedUnavailable {
                object_id: read.object_id.clone(),
                reason: reason.clone(),
            });
            continue;
        }
        // Scalar facts (mandatory identity) are already budgeted.
        let detail = if want_curve_detail {
            match &read.detail_facts {
                Some(detail_facts) => {
                    let detail_value = json!({"status":"available","value":detail_facts});
                    let candidate = entry_len(
                        &read.object_id,
                        &read.scalar_facts,
                        read.revision_tag.as_deref(),
                        Some(&detail_value),
                    ) - entry_len(
                        &read.object_id,
                        &read.scalar_facts,
                        read.revision_tag.as_deref(),
                        None,
                    );
                    if consumed + candidate <= request.budget_bytes {
                        consumed += candidate;
                        Detail::Available {
                            value: detail_facts.clone(),
                        }
                    } else {
                        omitted_detail.push(read.object_id.clone());
                        Detail::Unavailable {
                            reason: "budget_exceeded".to_string(),
                        }
                    }
                }
                None => Detail::Unavailable {
                    reason: "detail_not_available".to_string(),
                },
            }
        } else {
            Detail::Unavailable {
                reason: "detail_not_requested".to_string(),
            }
        };
        objects.push(PackedObject {
            object_id: read.object_id.clone(),
            scalar_facts: read.scalar_facts.clone(),
            revision_tag: read.revision_tag.clone(),
            detail,
        });
    }

    // Selection/layer context appears only when opted in.
    let mut context: Option<Value> = None;
    if (include_opted(want_selection, request.include_selection)
        || include_opted(want_layer, request.include_layer))
        && consumed < request.budget_bytes
    {
        let mut ctx = serde_json::Map::new();
        if include_opted(want_selection, request.include_selection) {
            ctx.insert(
                "selection".to_string(),
                json!({"available": true, "provenance": "context_pack_opt_in"}),
            );
        }
        if include_opted(want_layer, request.include_layer) {
            ctx.insert(
                "layer".to_string(),
                json!({"available": true, "provenance": "context_pack_opt_in"}),
            );
        }
        if !ctx.is_empty() {
            let context_value = Value::Object(ctx);
            let candidate = value_len(&context_value) + 14; // "context":<v>,
            if consumed + candidate <= request.budget_bytes {
                consumed += candidate;
                context = Some(context_value);
            } else {
                truncated = true;
            }
        }
    }

    if consumed > request.budget_bytes {
        truncated = true;
    }

    Ok(ContextPack {
        object_ids,
        objects,
        unavailable,
        omitted_detail,
        budget_bytes: request.budget_bytes,
        consumed_bytes: consumed,
        truncated,
        context,
    })
}

fn include_opted(want_kind: bool, opted_in: bool) -> bool {
    want_kind && opted_in
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn request(reads: Vec<ObjectRead>, budget: usize) -> ContextPackRequest {
        ContextPackRequest {
            reads,
            read_kinds: vec![ReadKind::Scalar, ReadKind::CurveDetail],
            budget_bytes: budget,
            include_selection: false,
            include_layer: false,
            revision_tag: Some("rev-1".to_string()),
        }
    }

    #[test]
    fn four_object_request_retains_ids_and_scalar_facts_marks_omitted_detail() {
        let reads: Vec<ObjectRead> = (0..4)
            .map(|i| {
                read(
                    &format!("00000000-0000-0000-0000-00000000000{i}"),
                    &format!("obj{i}"),
                )
            })
            .collect();
        let pack = build(&request(reads, 2048)).unwrap();
        assert_eq!(pack.object_ids.len(), 4);
        assert_eq!(pack.objects.len(), 4);
        // Ordering follows requested sequence, never hash-map iteration.
        for (i, obj) in pack.objects.iter().enumerate() {
            assert_eq!(
                obj.object_id,
                format!("00000000-0000-0000-0000-00000000000{i}")
            );
            assert_eq!(obj.scalar_facts["name"], format!("obj{i}"));
            assert_eq!(
                obj.detail,
                Detail::Unavailable {
                    reason: "budget_exceeded".to_string()
                }
            );
        }
        assert_eq!(pack.omitted_detail.len(), 4);
        assert!(!pack.truncated);
        assert!(pack.consumed_bytes <= pack.budget_bytes);
    }

    #[test]
    fn budget_too_small_for_mandatory_identity_refuses() {
        let reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
        let pack = build(&request(reads, 10));
        assert_eq!(pack, Err(PackError::BudgetTooSmall));
    }

    #[test]
    fn ordering_is_deterministic_not_hash_map() {
        let mut reads: Vec<ObjectRead> = (0..4)
            .map(|i| {
                read(
                    &format!("00000000-0000-0000-0000-00000000000{i}"),
                    &format!("obj{i}"),
                )
            })
            .collect();
        reads.reverse(); // requested order is reverse numeric
        let pack = build(&request(reads, 2048)).unwrap();
        let ids: Vec<_> = pack.objects.iter().map(|o| o.object_id.clone()).collect();
        assert_eq!(
            ids,
            vec![
                "00000000-0000-0000-0000-000000000003",
                "00000000-0000-0000-0000-000000000002",
                "00000000-0000-0000-0000-000000000001",
                "00000000-0000-0000-0000-000000000000"
            ]
        );
    }

    #[test]
    fn selection_and_layer_context_only_when_opted_in() {
        let reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
        // Not opted in: no context block.
        let mut req = request(reads.clone(), 2048);
        req.include_selection = false;
        req.include_layer = false;
        assert!(build(&req).unwrap().context.is_none());

        // Opted in to selection only.
        let mut req = request(reads.clone(), 2048);
        req.read_kinds = vec![ReadKind::Scalar, ReadKind::Selection];
        req.include_selection = true;
        let pack = build(&req).unwrap();
        assert!(pack.context.is_some());
        let ctx = pack.context.as_ref().unwrap();
        assert!(ctx.as_object().unwrap().contains_key("selection"));
        assert!(!ctx.as_object().unwrap().contains_key("layer"));

        // Opted in but read kind not requested: no context block.
        let mut req = request(reads, 2048);
        req.include_selection = true;
        assert!(build(&req).unwrap().context.is_none());
    }

    #[test]
    fn stale_revision_refuses() {
        // A read missing its revision tag when one is expected is stale.
        let mut reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
        reads[0].revision_tag = None;
        let req = request(reads, 2048);
        assert_eq!(build(&req), Err(PackError::StaleDocument));
    }

    #[test]
    fn mixed_revisions_refuse() {
        let mut reads: Vec<ObjectRead> = (0..2)
            .map(|i| {
                read(
                    &format!("00000000-0000-0000-0000-00000000000{i}"),
                    &format!("obj{i}"),
                )
            })
            .collect();
        reads[1].revision_tag = Some("rev-9".to_string()); // mixed with rev-1
        let req = request(reads, 2048);
        assert_eq!(build(&req), Err(PackError::MixedRevisions));
    }

    #[test]
    fn unavailable_object_preserves_reason() {
        let mut reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
        reads[0].unavailable = Some("object_not_found".to_string());
        reads[0].scalar_facts = Value::Null; // unavailable reads carry no facts
        let pack = build(&request(reads, 2048)).unwrap();
        assert_eq!(pack.objects.len(), 0);
        assert_eq!(pack.unavailable.len(), 1);
        assert_eq!(pack.unavailable[0].reason, "object_not_found");
        assert!(pack.omitted_detail.is_empty());
    }

    #[test]
    fn detail_fits_when_budget_allows() {
        let reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
        let pack = build(&request(reads, 10_000)).unwrap();
        assert_eq!(pack.objects.len(), 1);
        assert!(matches!(pack.objects[0].detail, Detail::Available { .. }));
        assert!(pack.omitted_detail.is_empty());
    }

    #[test]
    fn invalid_unknown_fields_are_rejected() {
        let raw: Value =
            serde_json::from_str(r#"{"reads":[],"budget_bytes":2048,"bogus":true}"#).unwrap();
        assert!(serde_json::from_value::<ContextPackRequest>(raw).is_err());
        // serde deny_unknown_fields rejects unknown keys at deserialization.
        let raw: Value = serde_json::from_str(r#"{"reads":[{"object_id":"00000000-0000-0000-0000-000000000001","scalar_facts":{"name":"x"}}],"budget_bytes":2048,"nope":1}"#).unwrap();
        assert!(serde_json::from_value::<ContextPackRequest>(raw).is_err());
    }
}
