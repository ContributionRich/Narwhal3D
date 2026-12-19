//! OURS: correlate an approved action receipt, a later object read, and
//! bounded fresh authoritative geometry measurements. Never upgrade old
//! publisher measurements or display proxies into proof of current geometry.
use crate::{
    box_action::Proposal,
    catalog,
    evidence_contract::GeometrySource,
    provider::{ToolCall, ToolResult},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// OURS: Default relative volume tolerance when a request omits `volume_relative_tolerance`.
/// OCCT exact volume integration uses 1e-13 eps; 1e-6 catches real discrepancies while
/// absorbing floating-point noise on transformed analytic solids.
pub const DEFAULT_VOLUME_REL_TOL: f64 = 1e-6;
/// OURS: Default absolute bounding-box coordinate tolerance when `bounds_tolerance` is omitted.
/// `occt.tight_bbox` uses `AddOptimal_s` with zero padding (at most ~1e-7 edge tolerance).
pub const DEFAULT_BOUNDS_ABS_TOL: f64 = 1e-6;
/// OURS: Default absolute curve arc-length tolerance when `curve_length_tolerance` is omitted.
pub const DEFAULT_CURVE_LENGTH_ABS_TOL: f64 = 1e-6;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub call_id: String,
    pub object_id: String,
}
impl Request {
    pub fn validate(&self) -> Result<(), &'static str> {
        validate_identity_fields(&self.call_id, &self.object_id)
    }
}

fn validate_identity_fields(call_id: &str, object_id: &str) -> Result<(), &'static str> {
    if call_id.is_empty()
        || call_id.len() > 128
        || call_id.chars().any(char::is_control)
        || !catalog::uuid(object_id)
    {
        return Err("invalid_verification_request");
    }
    Ok(())
}

fn valid_revision_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 256 && !token.chars().any(char::is_control)
}

fn valid_bounds(bounds: &[[f64; 3]; 2]) -> bool {
    bounds
        .iter()
        .flatten()
        .all(|v| v.is_finite() && v.abs() <= 1e9)
        && (0..3).all(|i| bounds[0][i] <= bounds[1][i])
}

fn valid_face_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn normalize_face_types(
    map: &BTreeMap<String, u32>,
) -> Result<BTreeMap<String, u32>, &'static str> {
    if map.len() > 32 {
        return Err("invalid_verification_request");
    }
    let mut normalized = BTreeMap::new();
    for (k, v) in map {
        if !valid_face_key(k) {
            return Err("invalid_verification_request");
        }
        let upper = k.to_ascii_uppercase();
        let entry = normalized.entry(upper).or_insert(0u32);
        *entry = entry
            .checked_add(*v)
            .ok_or("invalid_verification_request")?;
    }
    Ok(normalized)
}

/// OURS: Explicit, bounded geometry claims a `narwhal_verify` request may assert.
/// At least one claim field must be present; nothing is verified by default.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GeometryClaims {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub airtight: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_types: Option<BTreeMap<String, u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_relative_tolerance: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<[[f64; 3]; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds_tolerance: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curve_length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curve_length_tolerance: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<String>,
}

impl GeometryClaims {
    pub fn has_any_claim(&self) -> bool {
        self.solid.is_some()
            || self.airtight.is_some()
            || self.face_types.is_some()
            || self.face_count.is_some()
            || self.volume.is_some()
            || self.bounds.is_some()
            || self.curve_length.is_some()
            || self.units.is_some()
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.has_any_claim() {
            return Err("invalid_verification_request");
        }
        if self.volume_relative_tolerance.is_some() && self.volume.is_none() {
            return Err("invalid_verification_request");
        }
        if self.bounds_tolerance.is_some() && self.bounds.is_none() {
            return Err("invalid_verification_request");
        }
        if self.curve_length_tolerance.is_some() && self.curve_length.is_none() {
            return Err("invalid_verification_request");
        }
        if let Some(ref faces) = self.face_types {
            normalize_face_types(faces)?;
        }
        if let Some(v) = self.volume
            && (!v.is_finite() || v <= 0.0 || v > 1e18)
        {
            return Err("invalid_verification_request");
        }
        if let Some(rel) = self.volume_relative_tolerance
            && (!rel.is_finite() || rel <= 0.0 || rel > 0.01)
        {
            return Err("invalid_verification_request");
        }
        if let Some(ref b) = self.bounds
            && !valid_bounds(b)
        {
            return Err("invalid_verification_request");
        }
        if let Some(tol) = self.bounds_tolerance
            && (!tol.is_finite() || tol <= 0.0 || tol > 1e3)
        {
            return Err("invalid_verification_request");
        }
        if let Some(len) = self.curve_length
            && (!len.is_finite() || len <= 0.0 || len > 1e9)
        {
            return Err("invalid_verification_request");
        }
        if let Some(tol) = self.curve_length_tolerance
            && (!tol.is_finite() || tol <= 0.0 || tol > 1e3)
        {
            return Err("invalid_verification_request");
        }
        if let Some(ref units) = self.units
            && !crate::plan::fixed_scale_unit(units)
        {
            return Err("invalid_verification_request");
        }
        Ok(())
    }
}

/// Wire request accepted by `narwhal_verify` tool calls.
/// Keeps `Request` unchanged for backward-compatible Rust struct construction.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRequest {
    pub call_id: String,
    pub object_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claims: Option<GeometryClaims>,
}

impl From<Request> for ToolRequest {
    fn from(req: Request) -> Self {
        Self {
            call_id: req.call_id,
            object_id: req.object_id,
            expected_revision: None,
            claims: None,
        }
    }
}

impl ToolRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        validate_identity_fields(&self.call_id, &self.object_id)?;
        if let Some(ref rev) = self.expected_revision
            && !valid_revision_token(rev)
        {
            return Err("invalid_verification_request");
        }
        if let Some(ref claims) = self.claims {
            claims.validate()?;
        }
        Ok(())
    }
}

/// OURS: Host-supplied authoritative exact geometry measurement for `narwhal_verify`.
/// Only trusted main-thread host code may construct/supply this via the host-only
/// `verify_geometry` op; provider tool arguments can never supply a measurement.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FreshGeometryMeasurement {
    pub object_id: String,
    pub revision_token: String,
    pub units: String,
    pub document_tolerance: f64,
    pub authoritative_exact_geometry: bool,
    pub source: GeometrySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub airtight: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face_types: Option<BTreeMap<String, u32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<[[f64; 3]; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curve_length: Option<f64>,
}

struct Receipt {
    request: u64,
    object_id: Option<String>,
    confirmed: bool,
    reason: &'static str,
}
#[derive(Default)]
pub struct Evidence {
    approvals: BTreeMap<String, Proposal>,
    receipts: BTreeMap<String, Receipt>,
    reads: BTreeMap<String, u64>,
}
impl Evidence {
    pub fn approved_box(&mut self, proposal: Proposal) {
        if self.approvals.len() < 8 {
            self.approvals.insert(proposal.call_id.clone(), proposal);
        }
    }
    pub fn observe(&mut self, request: u64, call: &ToolCall, result: &ToolResult) {
        let out = &result.output;
        if call.name == "narwhal_object_summary"
            && !result.is_error
            && self.reads.len() < 128
            && let Some(id) = out
                .get("object_id")
                .and_then(Value::as_str)
                .filter(|id| catalog::uuid(id))
            && call
                .arguments
                .get("object_id")
                .and_then(Value::as_str)
                .is_some_and(|wanted| wanted.eq_ignore_ascii_case(id))
        {
            self.reads.insert(id.to_ascii_lowercase(), request);
        }
        if call.name != "narwhal_create_box" || self.receipts.len() >= 8 {
            return;
        }
        let approval = self.approvals.remove(&call.id);
        let id = out
            .get("object_id")
            .and_then(Value::as_str)
            .filter(|id| catalog::uuid(id))
            .map(str::to_ascii_lowercase);
        let mut reason = "action_failed_or_noop";
        let mut confirmed = false;
        if !result.is_error && out.get("created") == Some(&json!(true)) && id.is_some() {
            reason = "approval_not_observed";
            if let Some(approval) = approval {
                let expected_volume: f64 = approval.arguments.size.iter().product();
                confirmed = approval.request_token.request == request
                    && serde_json::from_value::<crate::box_action::BoxArgs>(Value::Object(
                        call.arguments.clone(),
                    ))
                    .ok()
                    .as_ref()
                        == Some(&approval.arguments)
                    && out["operation"] == "box"
                    && serde_json::from_value::<[f64; 3]>(out["origin"].clone()).ok()
                        == Some(approval.arguments.origin)
                    && serde_json::from_value::<[f64; 3]>(out["size"].clone()).ok()
                        == Some(approval.arguments.size)
                    && out["units"] == approval.expected.units
                    && out["closed_solid"] == true
                    && out["face_types"] == json!({"PLANE":6})
                    && out["volume"].as_f64().is_some_and(|v| {
                        v.is_finite() && (v - expected_volume).abs() <= expected_volume * 1e-10
                    });
                reason = if confirmed {
                    "approved_publisher_receipt"
                } else {
                    "action_receipt_mismatch"
                };
            }
        }
        self.receipts.insert(
            call.id.clone(),
            Receipt {
                request,
                object_id: id,
                confirmed,
                reason,
            },
        );
    }
    pub fn public_summary(&self) -> Value {
        json!({"known_action_results":self.receipts.len(),
            "approved_creation_receipts":self.receipts.values().filter(|receipt|receipt.confirmed).count(),
            "current_geometry_verified":false,"provider_text_is_geometry_evidence":false})
    }
    pub(crate) fn receipt_info(&self, call_id: &str) -> Option<(Option<String>, bool)> {
        self.receipts
            .get(call_id)
            .map(|r| (r.object_id.clone(), r.confirmed))
    }
    pub fn verify(&self, input: Request) -> Result<Value, &'static str> {
        input.validate()?;
        let receipt = self.receipts.get(&input.call_id);
        let matches = receipt.is_some_and(|r| {
            r.object_id.as_deref() == Some(input.object_id.to_ascii_lowercase().as_str())
        });
        let confirmed = matches && receipt.is_some_and(|r| r.confirmed);
        let observed = matches
            && receipt.is_some_and(|r| {
                self.reads
                    .get(&input.object_id.to_ascii_lowercase())
                    .is_some_and(|read| *read > r.request)
            });
        let reason = if !matches {
            "unknown_or_mismatched_action_object"
        } else {
            receipt.unwrap().reason
        };
        Ok(
            json!({"status":"verification_incomplete","call_id":input.call_id,"object_id":input.object_id,
            "creation_receipt_verified":confirmed,"post_action_object_observed":observed,
            "current_geometry_verified":false,"verified":false,"reason":reason,
                        "evidence_stages":crate::evidence_contract::verification_stages(confirmed,observed),
            "remaining":["fresh_authoritative_geometry_measurement_required","authoritative_content_revision_unavailable"],
            "summary":"A creation receipt and a later object read are not proof of current dimensions, topology or manufacturability."}),
        )
    }
    pub(crate) fn capsule_receipts(
        &self,
    ) -> (
        Vec<crate::resume_capsule::CommittedObject>,
        Vec<crate::resume_capsule::ReceiptProvenance>,
    ) {
        let mut objects = Vec::new();
        let mut receipts = Vec::new();
        for (call_id, receipt) in &self.receipts {
            let object_ids: Vec<String> = receipt
                .object_id
                .iter()
                .filter(|id| catalog::uuid(id))
                .map(|id| id.to_ascii_lowercase())
                .collect();
            if receipt.confirmed {
                for id in &object_ids {
                    objects.push(crate::resume_capsule::CommittedObject {
                        object_id: id.clone(),
                        call_id: call_id.clone(),
                        step_id: None,
                        operation: "narwhal_create_box".into(),
                        undo_serial: None,
                    });
                }
            }
            receipts.push(crate::resume_capsule::ReceiptProvenance {
                call_id: call_id.clone(),
                tool: "narwhal_create_box".into(),
                source: crate::resume_capsule::ReceiptSource::BoxVerification,
                applied: receipt.confirmed,
                undo_performed: false,
                undo_serial: None,
                object_ids,
                confirmed: receipt.confirmed,
            });
        }
        (objects, receipts)
    }

    pub fn verify_with_measurement(
        &self,
        input: &ToolRequest,
        measurement: Option<&FreshGeometryMeasurement>,
        external_receipt: Option<(bool, bool, bool)>,
    ) -> Result<Value, &'static str> {
        input.validate()?;
        let (receipt_exists, matches, confirmed, observed, receipt_reason) =
            if let Some((m, c, o)) = external_receipt {
                let r = if !m {
                    "unknown_or_mismatched_action_object"
                } else if c {
                    "approved_publisher_receipt"
                } else {
                    "approval_not_observed"
                };
                (true, m, c, o, r)
            } else {
                let base_legacy = self.verify(Request {
                    call_id: input.call_id.clone(),
                    object_id: input.object_id.clone(),
                })?;
                let exists = self.receipts.contains_key(&input.call_id);
                let c = base_legacy["creation_receipt_verified"] == true;
                let o = base_legacy["post_action_object_observed"] == true;
                let r = self
                    .receipts
                    .get(&input.call_id)
                    .filter(|rec| {
                        rec.object_id.as_deref()
                            == Some(input.object_id.to_ascii_lowercase().as_str())
                    })
                    .map_or("unknown_or_mismatched_action_object", |rec| rec.reason);
                let m = r != "unknown_or_mismatched_action_object";
                (exists, m, c, o, r)
            };

        let Some(m) = measurement else {
            if input.claims.is_none()
                && input.expected_revision.is_none()
                && external_receipt.is_none()
            {
                return self.verify(Request {
                    call_id: input.call_id.clone(),
                    object_id: input.object_id.clone(),
                });
            }
            let current_geometry_verified = false;
            let verified = false;
            let receipt_contradiction = receipt_exists && (!matches || !confirmed);
            let reason = if receipt_contradiction {
                receipt_reason
            } else {
                "fresh_authoritative_geometry_measurement_required"
            };
            let mut remaining = vec!["fresh_authoritative_geometry_measurement_required"];
            if input.expected_revision.is_none() {
                remaining.push("authoritative_content_revision_unavailable");
            }
            return Ok(json!({
                "status": "verification_incomplete",
                "call_id": input.call_id,
                "object_id": input.object_id,
                "creation_receipt_verified": confirmed,
                "post_action_object_observed": observed,
                "current_geometry_verified": current_geometry_verified,
                "verified": verified,
                "reason": reason,
                "evidence_stages": crate::evidence_contract::verification_stages(confirmed, observed),
                "remaining": remaining,
                "summary": "Fresh authoritative exact-geometry measurement is required to verify current geometry."
            }));
        };

        let fail = |status: &'static str,
                    code: Option<&'static str>,
                    reason: &'static str,
                    remaining: Vec<&'static str>,
                    checks: Option<Map<String, Value>>,
                    revision: Option<&str>| {
            let current_geometry_verified = false;
            let verified = false;
            let mut body = json!({
                "status": status,
                "call_id": input.call_id,
                "object_id": input.object_id,
                "creation_receipt_verified": confirmed,
                "post_action_object_observed": observed,
                "current_geometry_verified": current_geometry_verified,
                "verified": verified,
                "reason": reason,
                "evidence_stages": crate::evidence_contract::verification_stages(confirmed, observed),
                "remaining": remaining,
            });
            if let Some(code) = code {
                body["code"] = json!(code);
            }
            if let Some(checks) = checks {
                body["checks"] = Value::Object(checks);
            }
            if let Some(rev) = revision {
                body["revision"] = json!(rev);
            }
            Ok(body)
        };

        if receipt_exists && (!matches || !confirmed) {
            return fail(
                "verification_failed",
                None,
                receipt_reason,
                vec!["creation_receipt_unverified_or_mismatched"],
                None,
                None,
            );
        }
        if !catalog::uuid(&m.object_id) || !m.object_id.eq_ignore_ascii_case(&input.object_id) {
            return fail(
                "verification_failed",
                None,
                "measured_object_id_mismatch",
                vec!["measured_object_id_mismatch"],
                None,
                None,
            );
        }
        if !m.authoritative_exact_geometry {
            return fail(
                "verification_failed",
                None,
                "non_authoritative_geometry_measurement",
                vec!["fresh_authoritative_geometry_measurement_required"],
                None,
                None,
            );
        }
        if !valid_revision_token(&m.revision_token) {
            return fail(
                "verification_incomplete",
                None,
                "authoritative_content_revision_unavailable",
                vec!["authoritative_content_revision_unavailable"],
                None,
                None,
            );
        }
        if !crate::plan::fixed_scale_unit(&m.units)
            || !m.document_tolerance.is_finite()
            || m.document_tolerance <= 0.0
        {
            return fail(
                "verification_failed",
                None,
                "measurement_units_or_tolerance_unavailable",
                vec!["measurement_units_or_tolerance_unavailable"],
                None,
                Some(&m.revision_token),
            );
        }
        let Some(expected_rev) = input.expected_revision.as_deref() else {
            return fail(
                "verification_incomplete",
                None,
                "expected_content_revision_required",
                vec!["expected_content_revision_required"],
                None,
                Some(&m.revision_token),
            );
        };
        if expected_rev != m.revision_token {
            return fail(
                "stale",
                Some("stale_document_revision"),
                "stale_document_revision",
                vec!["stale_document_revision"],
                None,
                Some(&m.revision_token),
            );
        }
        let Some(claims) = input.claims.as_ref() else {
            return fail(
                "verification_incomplete",
                None,
                "verification_claims_required",
                vec!["verification_claims_required"],
                None,
                Some(&m.revision_token),
            );
        };

        let (checks, mismatches) = evaluate_claims(claims, m);
        if !mismatches.is_empty() {
            return fail(
                "verification_failed",
                None,
                mismatches[0],
                mismatches,
                Some(checks),
                Some(&m.revision_token),
            );
        }

        let current_geometry_verified = true;
        let verified = true;
        Ok(json!({
            "status": "verified",
            "call_id": input.call_id,
            "object_id": input.object_id,
            "creation_receipt_verified": confirmed,
            "post_action_object_observed": observed,
            "current_geometry_verified": current_geometry_verified,
            "verified": verified,
            "reason": "current_geometry_verified",
            "revision": m.revision_token,
            "measured_source": m.source,
            "checks": Value::Object(checks),
            "evidence_stages": crate::evidence_contract::verification_stages_measured(
                confirmed,
                observed,
                m.source,
                &m.revision_token,
            ),
            "remaining": []
        }))
    }
}

fn evaluate_claims(
    claims: &GeometryClaims,
    m: &FreshGeometryMeasurement,
) -> (Map<String, Value>, Vec<&'static str>) {
    let mut checks = Map::new();
    let mut mismatches = Vec::new();

    if let Some(ref expected_units) = claims.units {
        let passed = expected_units == &m.units;
        if !passed {
            mismatches.push("units_mismatch");
        }
        checks.insert(
            "units".into(),
            json!({"passed": passed, "expected": expected_units, "measured": m.units}),
        );
    }
    if let Some(expected_solid) = claims.solid {
        match m.solid {
            Some(measured) => {
                let passed = measured == expected_solid;
                if !passed {
                    mismatches.push("solid_mismatch");
                }
                checks.insert(
                    "solid".into(),
                    json!({"passed": passed, "expected": expected_solid, "measured": measured}),
                );
            }
            None => {
                mismatches.push("solid_measurement_unavailable");
                checks.insert(
                    "solid".into(),
                    json!({"passed": false, "reason": "solid_measurement_unavailable"}),
                );
            }
        }
    }
    if let Some(expected_airtight) = claims.airtight {
        match m.airtight {
            Some(measured) => {
                let passed = measured == expected_airtight;
                if !passed {
                    mismatches.push("airtight_mismatch");
                }
                checks.insert(
                    "airtight".into(),
                    json!({"passed": passed, "expected": expected_airtight, "measured": measured}),
                );
            }
            None => {
                mismatches.push("airtight_measurement_unavailable");
                checks.insert(
                    "airtight".into(),
                    json!({"passed": false, "reason": "airtight_measurement_unavailable"}),
                );
            }
        }
    }
    if let Some(ref expected_faces) = claims.face_types {
        match m.face_types.as_ref() {
            Some(measured_raw) => {
                let expected_norm = normalize_face_types(expected_faces).unwrap_or_default();
                let passed = match normalize_face_types(measured_raw) {
                    Ok(measured_norm) => {
                        let eq = expected_norm == measured_norm;
                        checks.insert(
                            "face_types".into(),
                            json!({"passed": eq, "expected": expected_norm, "measured": measured_norm}),
                        );
                        eq
                    }
                    Err(_) => {
                        checks.insert(
                            "face_types".into(),
                            json!({"passed": false, "reason": "face_types_measurement_invalid"}),
                        );
                        false
                    }
                };
                if !passed {
                    mismatches.push("face_types_mismatch");
                }
            }
            None => {
                mismatches.push("face_types_measurement_unavailable");
                checks.insert(
                    "face_types".into(),
                    json!({"passed": false, "reason": "face_types_measurement_unavailable"}),
                );
            }
        }
    }
    if let Some(expected_count) = claims.face_count {
        match m.face_types.as_ref() {
            Some(measured_raw) => {
                let total: Option<u64> = measured_raw
                    .values()
                    .try_fold(0u64, |acc, &v| acc.checked_add(u64::from(v)));
                let passed = total == Some(u64::from(expected_count));
                if !passed {
                    mismatches.push("face_count_mismatch");
                }
                checks.insert(
                    "face_count".into(),
                    json!({"passed": passed, "expected": expected_count, "measured": total}),
                );
            }
            None => {
                mismatches.push("face_count_measurement_unavailable");
                checks.insert(
                    "face_count".into(),
                    json!({"passed": false, "reason": "face_count_measurement_unavailable"}),
                );
            }
        }
    }
    if let Some(expected_vol) = claims.volume {
        let rel_tol = claims
            .volume_relative_tolerance
            .unwrap_or(DEFAULT_VOLUME_REL_TOL);
        let tol = (expected_vol * rel_tol).max(1e-12);
        match m.volume {
            Some(measured) if measured.is_finite() && measured > 0.0 => {
                let passed = (measured - expected_vol).abs() <= tol;
                if !passed {
                    mismatches.push("volume_out_of_tolerance");
                }
                checks.insert(
                    "volume".into(),
                    json!({"passed": passed, "expected": expected_vol, "measured": measured, "tolerance": tol}),
                );
            }
            Some(_) => {
                mismatches.push("volume_measurement_invalid");
                checks.insert(
                    "volume".into(),
                    json!({"passed": false, "reason": "volume_measurement_invalid"}),
                );
            }
            None => {
                mismatches.push("volume_measurement_unavailable");
                checks.insert(
                    "volume".into(),
                    json!({"passed": false, "reason": "volume_measurement_unavailable"}),
                );
            }
        }
    }
    if let Some(expected_bounds) = claims.bounds {
        let abs_tol = claims.bounds_tolerance.unwrap_or(DEFAULT_BOUNDS_ABS_TOL);
        match m.bounds {
            Some(measured) if valid_bounds(&measured) => {
                let effective_tolerances = [
                    std::array::from_fn::<f64, 3, _>(|i| {
                        abs_tol.max(expected_bounds[0][i].abs() * 1e-7)
                    }),
                    std::array::from_fn::<f64, 3, _>(|i| {
                        abs_tol.max(expected_bounds[1][i].abs() * 1e-7)
                    }),
                ];
                let passed = expected_bounds
                    .iter()
                    .flatten()
                    .zip(measured.iter().flatten())
                    .zip(effective_tolerances.iter().flatten())
                    .all(|((exp, got), tol)| (got - exp).abs() <= *tol);
                if !passed {
                    mismatches.push("bounds_out_of_tolerance");
                }
                checks.insert(
                    "bounds".into(),
                    json!({
                        "passed": passed,
                        "expected": expected_bounds,
                        "measured": measured,
                        "tolerance": abs_tol,
                        "relative_allowance": 1e-7,
                        "effective_tolerances": effective_tolerances
                    }),
                );
            }
            Some(_) => {
                mismatches.push("bounds_measurement_invalid");
                checks.insert(
                    "bounds".into(),
                    json!({"passed": false, "reason": "bounds_measurement_invalid"}),
                );
            }
            None => {
                mismatches.push("bounds_measurement_unavailable");
                checks.insert(
                    "bounds".into(),
                    json!({"passed": false, "reason": "bounds_measurement_unavailable"}),
                );
            }
        }
    }
    if let Some(expected_len) = claims.curve_length {
        let abs_tol = claims
            .curve_length_tolerance
            .unwrap_or(DEFAULT_CURVE_LENGTH_ABS_TOL);
        let tol = abs_tol.max(expected_len * 1e-7);
        match m.curve_length {
            Some(measured) if measured.is_finite() && measured > 0.0 => {
                let passed = (measured - expected_len).abs() <= tol;
                if !passed {
                    mismatches.push("curve_length_out_of_tolerance");
                }
                checks.insert(
                    "curve_length".into(),
                    json!({"passed": passed, "expected": expected_len, "measured": measured, "tolerance": tol}),
                );
            }
            Some(_) => {
                mismatches.push("curve_length_measurement_invalid");
                checks.insert(
                    "curve_length".into(),
                    json!({"passed": false, "reason": "curve_length_measurement_invalid"}),
                );
            }
            None => {
                mismatches.push("curve_length_measurement_unavailable");
                checks.insert(
                    "curve_length".into(),
                    json!({"passed": false, "reason": "curve_length_measurement_unavailable"}),
                );
            }
        }
    }

    (checks, mismatches)
}

pub fn schema() -> Value {
    let vec3 = json!({"type":"array","items":{"type":"number","minimum":-1e9,"maximum":1e9},"minItems":3,"maxItems":3});
    json!({
        "type": "object",
        "properties": {
            "call_id": {"type": "string", "minLength": 1, "maxLength": 128},
            "object_id": {"type": "string", "format": "uuid", "minLength": 36, "maxLength": 36},
            "expected_revision": {"type": "string", "minLength": 1, "maxLength": 256},
            "claims": {
                "type": "object",
                "minProperties": 1,
                "properties": {
                    "solid": {"type": "boolean"},
                    "airtight": {"type": "boolean"},
                    "face_types": {
                        "type": "object",
                        "additionalProperties": {"type": "integer", "minimum": 0, "maximum": u32::MAX}
                    },
                    "face_count": {"type": "integer", "minimum": 0, "maximum": u32::MAX},
                    "volume": {"type": "number", "exclusiveMinimum": 0, "maximum": 1e18},
                    "volume_relative_tolerance": {"type": "number", "exclusiveMinimum": 0, "maximum": 0.01},
                    "bounds": {"type": "array", "items": vec3, "minItems": 2, "maxItems": 2},
                    "bounds_tolerance": {"type": "number", "exclusiveMinimum": 0, "maximum": 1000},
                    "curve_length": {"type": "number", "exclusiveMinimum": 0, "maximum": 1e9},
                    "curve_length_tolerance": {"type": "number", "exclusiveMinimum": 0, "maximum": 1000},
                    "units": {"type": "string", "minLength": 1, "maxLength": 64}
                },
                "additionalProperties": false
            }
        },
        "required": ["call_id", "object_id"],
        "additionalProperties": false
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBJ: &str = "00000000-0000-0000-0000-00000000000a";
    const OTHER: &str = "00000000-0000-0000-0000-00000000000b";

    fn box_measurement() -> FreshGeometryMeasurement {
        FreshGeometryMeasurement {
            object_id: OBJ.into(),
            revision_token: "docrev:1:abc".into(),
            units: "Millimeters".into(),
            document_tolerance: 0.01,
            authoritative_exact_geometry: true,
            source: GeometrySource::OcctMaster,
            solid: Some(true),
            airtight: Some(true),
            face_types: Some(BTreeMap::from([("PLANE".into(), 6)])),
            volume: Some(24.0),
            bounds: Some([[0.0, 0.0, 0.0], [2.0, 3.0, 4.0]]),
            curve_length: None,
        }
    }

    fn box_claims() -> GeometryClaims {
        GeometryClaims {
            solid: Some(true),
            airtight: Some(true),
            face_types: Some(BTreeMap::from([("plane".into(), 6)])),
            face_count: Some(6),
            volume: Some(24.0),
            bounds: Some([[0.0, 0.0, 0.0], [2.0, 3.0, 4.0]]),
            units: Some("Millimeters".into()),
            ..Default::default()
        }
    }

    #[test]
    fn fresh_measurement_verifies_matching_claims_and_revision() {
        let ev = Evidence::default();
        let req = ToolRequest {
            call_id: "box1".into(),
            object_id: OBJ.into(),
            expected_revision: Some("docrev:1:abc".into()),
            claims: Some(box_claims()),
        };
        let out = ev
            .verify_with_measurement(&req, Some(&box_measurement()), None)
            .unwrap();
        assert_eq!(out["verified"], true);
        assert_eq!(out["current_geometry_verified"], true);
        assert_eq!(out["status"], "verified");
        assert_eq!(out["reason"], "current_geometry_verified");
        assert_eq!(out["remaining"], json!([]));
        assert_eq!(out["evidence_stages"]["overall"], "currently_measured");
    }

    #[test]
    fn rejects_stale_revision_non_authoritative_and_out_of_tolerance_claims() {
        let ev = Evidence::default();
        let base_req = ToolRequest {
            call_id: "box1".into(),
            object_id: OBJ.into(),
            expected_revision: Some("docrev:1:abc".into()),
            claims: Some(box_claims()),
        };

        // Stale revision -> stale code, verified: false
        let mut stale_m = box_measurement();
        stale_m.revision_token = "docrev:2:def".into();
        let stale_out = ev
            .verify_with_measurement(&base_req, Some(&stale_m), None)
            .unwrap();
        assert_eq!(stale_out["verified"], false);
        assert_eq!(stale_out["current_geometry_verified"], false);
        assert_eq!(stale_out["status"], "stale");
        assert_eq!(stale_out["code"], "stale_document_revision");

        // Non-authoritative (proxy/mesh) -> refused
        let mut proxy_m = box_measurement();
        proxy_m.authoritative_exact_geometry = false;
        let proxy_out = ev
            .verify_with_measurement(&base_req, Some(&proxy_m), None)
            .unwrap();
        assert_eq!(proxy_out["verified"], false);
        assert_eq!(
            proxy_out["reason"],
            "non_authoritative_geometry_measurement"
        );

        // Wrong object_id -> refused
        let mut wrong_id_m = box_measurement();
        wrong_id_m.object_id = OTHER.into();
        let wrong_id_out = ev
            .verify_with_measurement(&base_req, Some(&wrong_id_m), None)
            .unwrap();
        assert_eq!(wrong_id_out["verified"], false);
        assert_eq!(wrong_id_out["reason"], "measured_object_id_mismatch");

        // Broken airtightness -> refused with airtight_mismatch
        let mut open_m = box_measurement();
        open_m.airtight = Some(false);
        let open_out = ev
            .verify_with_measurement(&base_req, Some(&open_m), None)
            .unwrap();
        assert_eq!(open_out["verified"], false);
        assert_eq!(open_out["reason"], "airtight_mismatch");

        // Out-of-tolerance volume -> refused
        let mut vol_m = box_measurement();
        vol_m.volume = Some(24.01);
        let vol_out = ev
            .verify_with_measurement(&base_req, Some(&vol_m), None)
            .unwrap();
        assert_eq!(vol_out["verified"], false);
        assert_eq!(vol_out["reason"], "volume_out_of_tolerance");

        // Out-of-tolerance bounds -> refused
        let mut bounds_m = box_measurement();
        bounds_m.bounds = Some([[0.0, 0.0, 0.0], [2.0, 3.0, 4.01]]);
        let bounds_out = ev
            .verify_with_measurement(&base_req, Some(&bounds_m), None)
            .unwrap();
        assert_eq!(bounds_out["verified"], false);
        assert_eq!(bounds_out["reason"], "bounds_out_of_tolerance");
    }

    #[test]
    fn empty_claims_or_missing_revision_never_verify() {
        let empty = GeometryClaims::default();
        assert_eq!(empty.validate(), Err("invalid_verification_request"));

        let ev = Evidence::default();
        let no_rev_req = ToolRequest {
            call_id: "box1".into(),
            object_id: OBJ.into(),
            expected_revision: None,
            claims: Some(box_claims()),
        };
        let out = ev
            .verify_with_measurement(&no_rev_req, Some(&box_measurement()), None)
            .unwrap();
        assert_eq!(out["verified"], false);
        assert_eq!(out["reason"], "expected_content_revision_required");
    }
}
