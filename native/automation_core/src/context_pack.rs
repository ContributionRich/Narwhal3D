//! Deterministic context pack builder over explicitly requested object UUIDs
//! and read kinds.
//!
//! Trust boundary: the provider-facing [`ContextPackSelection`] carries only
//! requested object IDs, read kinds, the byte budget and opt-in flags. It
//! carries no facts and no revision tags. Scalar/detail facts enter only
//! through [`ContextPackRequest`], which the host builds from SDK reads it
//! gathered itself (see `narwhal3d/ai_modeling.py` and the
//! `build_context_pack` native op) — never by deserializing provider tool
//! arguments. [`build`] must therefore only be called with host-trusted reads.
//!
//! Mandatory identity (object id + scalar facts) is retained before optional
//! detail. Ordering follows the requested UUID sequence; hash-map iteration is
//! never used, so output ordering is stable across builds. The byte budget
//! bounds the *exact serialized* [`ContextPack`]: optional detail is evicted
//! first and its omission is recorded explicitly, never silently truncated,
//! and a pack whose mandatory identity alone exceeds the budget is refused
//! rather than returned oversized.
//!
//! Per-object `revision_tag` values are opaque observations of individual
//! objects (host `document_revision_token` witnesses are distinct per
//! object); they are preserved verbatim and never compared for equality
//! across objects. Consistency of the whole read set is instead guarded by a
//! separate trusted local bracket: the host hashes the encoded document
//! before and after gathering reads and passes both local fingerprints
//! (`document_fingerprint_before`/`_after`, never exposed in the pack). A
//! mismatch refuses the pack as stale rather than producing an authoritative
//! composite from mixed observations.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Hard ceiling on the number of objects a single pack may reference.
pub const MAX_OBJECTS: usize = 64;
/// Hard ceiling on the number of read kinds in one request.
pub const MAX_READ_KINDS: usize = 8;
/// Smallest budget that can hold one mandatory identity record.
const MIN_BUDGET: usize = 64;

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

/// Provider-facing selection: requested IDs/read kinds/budget only.
///
/// This is the sole shape the `narwhal_context_pack` tool accepts from a
/// provider or MCP caller. There is deliberately no `reads`, `scalar_facts`,
/// `detail_facts` or revision field here, so a provider cannot forge host
/// evidence; the host gathers trusted observations for exactly these IDs
/// before native assembly.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextPackSelection {
    /// Explicitly requested object UUIDs, in the requested order.
    pub object_ids: Vec<String>,
    #[serde(default)]
    pub read_kinds: Vec<ReadKind>,
    pub budget_bytes: usize,
    #[serde(default)]
    pub include_selection: bool,
    #[serde(default)]
    pub include_layer: bool,
}

impl ContextPackSelection {
    pub fn validate(&self) -> Result<(), PackError> {
        if self.object_ids.is_empty() || self.object_ids.len() > MAX_OBJECTS {
            return Err(PackError::InvalidArguments);
        }
        if self.read_kinds.len() > MAX_READ_KINDS {
            return Err(PackError::InvalidArguments);
        }
        let mut seen_ids: HashSet<&str> = HashSet::new();
        for id in &self.object_ids {
            if !is_uuid(id) || !seen_ids.insert(id.as_str()) {
                return Err(PackError::InvalidArguments);
            }
        }
        let mut seen_kinds: Vec<ReadKind> = Vec::new();
        for kind in &self.read_kinds {
            if seen_kinds.contains(kind) {
                return Err(PackError::InvalidArguments);
            }
            seen_kinds.push(*kind);
        }
        if self.budget_bytes < MIN_BUDGET {
            return Err(PackError::BudgetTooSmall);
        }
        Ok(())
    }
}

/// One explicitly requested object's raw read result from the host/reader.
///
/// Host-trusted only: constructed by Python host glue from SDK reads, never
/// deserialized from provider tool arguments.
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
    /// Per-object host revision observation. Opaque and distinct per object;
    /// preserved verbatim, never equality-compared across objects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_tag: Option<String>,
    /// Why this object could not be read, if unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

/// Bounded context pack assembly request. Host-trusted: `reads` and the
/// document fingerprint bracket come from local SDK reads, not the provider.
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
    /// Host-only local document fingerprint captured before gathering reads.
    /// Never serialized into the pack. Must be paired with the after value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_fingerprint_before: Option<String>,
    /// Host-only local document fingerprint captured after gathering reads.
    /// A mismatch with `before` refuses the pack as stale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_fingerprint_after: Option<String>,
    /// Host-gathered selection summary, used only when selection is opted in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_facts: Option<Value>,
    /// Host-gathered layer summary, used only when layer is opted in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_facts: Option<Value>,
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

/// Bounded context pack assembly result. `consumed_bytes` is the exact
/// serialized length of this value (serde_json compact), always
/// `<= budget_bytes` on success.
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

/// Exact serialized size of `pack`, fixing `consumed_bytes` to that size.
/// The digit width of `consumed_bytes` feeds its own serialized length, so
/// iterate to the fixed point (monotone, converges within a few rounds).
fn measured_len(pack: &mut ContextPack) -> usize {
    for _ in 0..16 {
        let len = serde_json::to_vec(pack).map_or(0, |b| b.len());
        if pack.consumed_bytes == len {
            return len;
        }
        pack.consumed_bytes = len;
    }
    pack.consumed_bytes
}

fn unavailable_detail(reason: &str) -> Detail {
    Detail::Unavailable {
        reason: reason.to_string(),
    }
}

/// Assemble a bounded, deterministic context pack from explicit host reads.
///
/// Exact-budget contract: every candidate is measured as its real serialized
/// form (see [`measured_len`]), so `consumed_bytes <= budget_bytes` holds for
/// the returned pack, mandatory identity that cannot fit is refused with
/// [`PackError::BudgetTooSmall`] (never an oversized pack), and a tiny detail
/// that serializes smaller than the unavailable placeholder is kept when it
/// fits instead of being evicted by estimate arithmetic.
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
    {
        let mut seen_ids: HashSet<&str> = HashSet::new();
        let mut seen_kinds: Vec<ReadKind> = Vec::new();
        for kind in &request.read_kinds {
            if seen_kinds.contains(kind) {
                return Err(PackError::InvalidArguments);
            }
            seen_kinds.push(*kind);
        }
        for read in &request.reads {
            if !is_uuid(&read.object_id) || !seen_ids.insert(read.object_id.as_str()) {
                return Err(PackError::InvalidArguments);
            }
            if read.unavailable.is_none() && read.scalar_facts.is_null() {
                return Err(PackError::InvalidArguments);
            }
            if read.unavailable.as_deref().is_some_and(str::is_empty) {
                return Err(PackError::InvalidArguments);
            }
        }
    }

    // Trusted local equality guard: distinct per-object revision tokens are
    // NOT compared (they legitimately differ per object). The host brackets
    // the whole gathering with encoded-document fingerprints; a change
    // between them means the reads may span a document edit, so refuse
    // rather than build an authoritative composite.
    match (
        &request.document_fingerprint_before,
        &request.document_fingerprint_after,
    ) {
        (Some(before), Some(after)) => {
            if before.is_empty() || after.is_empty() {
                return Err(PackError::InvalidArguments);
            }
            if before != after {
                return Err(PackError::StaleDocument);
            }
        }
        (None, None) => {}
        _ => return Err(PackError::InvalidArguments),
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

    let object_ids: Vec<String> = request.reads.iter().map(|r| r.object_id.clone()).collect();
    let unavailable: Vec<PackedUnavailable> = request
        .reads
        .iter()
        .filter_map(|r| {
            r.unavailable.as_ref().map(|reason| PackedUnavailable {
                object_id: r.object_id.clone(),
                reason: reason.clone(),
            })
        })
        .collect();

    // Mandatory pack first: identities + scalar facts (+ per-object tags and
    // the unavailable list). Each present detail starts at whichever final
    // representation is smaller — available, or the explicit-unavailable
    // placeholder *including its omitted_detail entry* — because a tiny
    // detail can serialize smaller than the placeholder. The baseline is
    // therefore the smallest achievable pack; measured exactly, refusal
    // here is BudgetTooSmall, never an oversized/truncated return.
    let mut omitted_detail: Vec<String> = Vec::new();
    let mut objects: Vec<PackedObject> = Vec::new();
    // Indices (into `objects`) whose detail is present but placeholder-based
    // and may still be upgraded to available if the exact budget allows.
    let mut upgradeable: Vec<usize> = Vec::new();
    for read in request.reads.iter().filter(|r| r.unavailable.is_none()) {
        let detail = if !want_curve_detail {
            unavailable_detail("detail_not_requested")
        } else {
            match &read.detail_facts {
                None => unavailable_detail("detail_not_available"),
                Some(detail_facts) => {
                    let available = Detail::Available {
                        value: detail_facts.clone(),
                    };
                    let placeholder = unavailable_detail("budget_exceeded");
                    let available_len = serde_json::to_vec(&available).map_or(0, |b| b.len());
                    let placeholder_len = serde_json::to_vec(&placeholder).map_or(0, |b| b.len())
                        + serde_json::to_vec(&read.object_id).map_or(0, |b| b.len())
                        + 1; // omitted_detail entry + comma
                    if available_len <= placeholder_len {
                        available
                    } else {
                        upgradeable.push(objects.len());
                        omitted_detail.push(read.object_id.clone());
                        placeholder
                    }
                }
            }
        };
        objects.push(PackedObject {
            object_id: read.object_id.clone(),
            scalar_facts: read.scalar_facts.clone(),
            revision_tag: read.revision_tag.clone(),
            detail,
        });
    }
    let mut pack = ContextPack {
        object_ids: object_ids.clone(),
        objects,
        unavailable,
        omitted_detail,
        budget_bytes: request.budget_bytes,
        consumed_bytes: 0,
        truncated: false,
        context: None,
    };
    if measured_len(&mut pack) > request.budget_bytes {
        return Err(PackError::BudgetTooSmall);
    }

    // Optional detail upgrades next, in requested order, measured exactly
    // per candidate (including removal from omitted_detail): keep only if
    // the whole serialized pack still fits.
    for index in upgradeable {
        let object_id = pack.objects[index].object_id.clone();
        let read = request
            .reads
            .iter()
            .find(|r| r.object_id == object_id)
            .expect("packed object originates from reads");
        let detail_facts = read.detail_facts.clone().expect("upgradeable has detail");
        let mut candidate = pack.clone();
        candidate.objects[index].detail = Detail::Available {
            value: detail_facts,
        };
        candidate.omitted_detail.retain(|id| id != &object_id);
        if measured_len(&mut candidate) <= request.budget_bytes {
            pack = candidate;
        }
    }

    // Selection/layer context appears only when opted in (read kind requested
    // AND include flag set). Host-gathered facts are used when supplied;
    // otherwise the omission is explicit and unavailable, never fabricated.
    let include_selection = want_selection && request.include_selection;
    let include_layer = want_layer && request.include_layer;
    if include_selection || include_layer {
        let mut ctx = serde_json::Map::new();
        if include_selection {
            ctx.insert(
                "selection".to_string(),
                request.selection_facts.clone().unwrap_or_else(
                    || json!({"available": false, "reason": "detail_not_available"}),
                ),
            );
        }
        if include_layer {
            ctx.insert(
                "layer".to_string(),
                request.layer_facts.clone().unwrap_or_else(
                    || json!({"available": false, "reason": "detail_not_available"}),
                ),
            );
        }
        let mut candidate = pack.clone();
        candidate.context = Some(Value::Object(ctx));
        if measured_len(&mut candidate) <= request.budget_bytes {
            pack = candidate;
        } else {
            pack.truncated = true;
        }
    }

    // Final exact measurement with the real consumed_bytes value in place.
    let len = measured_len(&mut pack);
    debug_assert!(len <= pack.budget_bytes);
    Ok(pack)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scalar_facts(name: &str) -> Value {
        json!({"name": name, "layer": "00000000-0000-0000-0000-000000000001",
            "color": [255, 0, 0], "visible": true, "storage_type": "Curve",
            "description": "a descriptive identity string",
            "created_by": "user", "modified": false, "tags": ["a", "b", "c"]})
    }

    fn detail_facts() -> Value {
        // >=1024-byte optional detail, per the #640 fixture shape: a 2048-byte
        // budget retains the four mandatory identities but no such detail.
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

    fn request(reads: Vec<ObjectRead>, budget: usize) -> ContextPackRequest {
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
        assert_eq!(
            serde_json::to_vec(&pack).unwrap().len(),
            pack.consumed_bytes
        );
        assert!(pack.consumed_bytes <= pack.budget_bytes);
    }

    #[test]
    fn budget_too_small_for_mandatory_identity_refuses() {
        let reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
        assert_eq!(build(&request(reads, 10)), Err(PackError::BudgetTooSmall));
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
        reads.reverse();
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
        let mut req = request(reads.clone(), 2048);
        req.include_selection = false;
        req.include_layer = false;
        assert!(build(&req).unwrap().context.is_none());

        let mut req = request(reads.clone(), 2048);
        req.read_kinds = vec![ReadKind::Scalar, ReadKind::Selection];
        req.include_selection = true;
        let pack = build(&req).unwrap();
        assert!(pack.context.is_some());
        let ctx = pack.context.as_ref().unwrap();
        assert!(ctx.as_object().unwrap().contains_key("selection"));
        assert!(!ctx.as_object().unwrap().contains_key("layer"));
        // No host-gathered facts supplied: explicit unavailable, not fabricated.
        assert_eq!(ctx["selection"]["available"], false);
        assert_eq!(ctx["selection"]["reason"], "detail_not_available");

        let mut req = request(reads, 2048);
        req.include_selection = true;
        assert!(build(&req).unwrap().context.is_none());
    }

    #[test]
    fn unavailable_object_preserves_reason() {
        let mut reads = vec![read("00000000-0000-0000-0000-000000000001", "obj1")];
        reads[0].unavailable = Some("object_not_found".to_string());
        reads[0].scalar_facts = Value::Null;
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
        assert_eq!(
            serde_json::to_vec(&pack).unwrap().len(),
            pack.consumed_bytes
        );
    }

    #[test]
    fn invalid_unknown_fields_are_rejected() {
        let raw: Value =
            serde_json::from_str(r#"{"reads":[],"budget_bytes":2048,"bogus":true}"#).unwrap();
        assert!(serde_json::from_value::<ContextPackRequest>(raw).is_err());
        let raw: Value = serde_json::from_str(r#"{"reads":[{"object_id":"00000000-0000-0000-0000-000000000001","scalar_facts":{"name":"x"}}],"budget_bytes":2048,"nope":1}"#).unwrap();
        assert!(serde_json::from_value::<ContextPackRequest>(raw).is_err());
        // Provider selection rejects forged fact/revision fields outright.
        let raw: Value = serde_json::from_str(r#"{"object_ids":["00000000-0000-0000-0000-000000000001"],"budget_bytes":2048,"scalar_facts":{"name":"forged"}}"#).unwrap();
        assert!(serde_json::from_value::<ContextPackSelection>(raw).is_err());
    }

    /// The native `validate_context_pack_selection` op is the sole selection
    /// policy authority; it normalizes defaults for Python consumers and refuses
    /// forged facts, duplicates, bad UUIDs/kinds and under-minimum budgets
    /// with stable codes. Python holds no mirrored validation rules.
    #[test]
    fn validate_selection_op_normalizes_and_rejects_forged() {
        let ok = crate::exchange(
            0,
            r#"{"op":"validate_context_pack_selection","arguments":{"object_ids":["00000000-0000-0000-0000-000000000001"],"budget_bytes":2048}}"#,
        )
        .unwrap();
        assert_eq!(ok["status"], "context_pack_selection_validated");
        assert_eq!(
            ok["selection"]["object_ids"],
            json!(["00000000-0000-0000-0000-000000000001"])
        );
        assert_eq!(ok["selection"]["read_kinds"], json!([]));
        assert_eq!(ok["selection"]["budget_bytes"], 2048);
        assert_eq!(ok["selection"]["include_selection"], false);
        assert_eq!(ok["selection"]["include_layer"], false);

        for forged in [
            r#"{"op":"validate_context_pack_selection","arguments":{"object_ids":["00000000-0000-0000-0000-000000000001"],"budget_bytes":2048,"scalar_facts":{"name":"forged"}}}"#,
            r#"{"op":"validate_context_pack_selection","arguments":{"object_ids":["00000000-0000-0000-0000-000000000001"],"budget_bytes":2048,"reads":[]}}"#,
            r#"{"op":"validate_context_pack_selection","arguments":{"object_ids":["00000000-0000-0000-0000-000000000001","00000000-0000-0000-0000-000000000001"],"budget_bytes":2048}}"#,
            r#"{"op":"validate_context_pack_selection","arguments":{"object_ids":["not-a-uuid"],"budget_bytes":2048}}"#,
            r#"{"op":"validate_context_pack_selection","arguments":{"object_ids":["00000000-0000-0000-0000-000000000001"],"budget_bytes":2048,"read_kinds":["bogus"]}}"#,
            r#"{"op":"validate_context_pack_selection","arguments":{"object_ids":["00000000-0000-0000-0000-000000000001"],"budget_bytes":2048,"read_kinds":["scalar","scalar"]}}"#,
            r#"{"op":"validate_context_pack_selection","arguments":{"budget_bytes":2048}}"#,
            r#"{"op":"validate_context_pack_selection","arguments":["not-an-object"]}"#,
        ] {
            assert_eq!(
                crate::exchange(0, forged).unwrap_err(),
                "invalid_context_pack_arguments",
                "{forged}"
            );
        }

        assert_eq!(
            crate::exchange(
                0,
                r#"{"op":"validate_context_pack_selection","arguments":{"object_ids":["00000000-0000-0000-0000-000000000001"],"budget_bytes":10}}"#,
            )
            .unwrap_err(),
            "context_pack_budget_too_small"
        );
    }
}
