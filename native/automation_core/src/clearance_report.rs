//! Bounded multi-object clearance report over exact pair measurements.
//!
//! Policy, schema validation, admission rules, context-pin checks, and
//! threshold aggregation are OURS and live in Rust. Exact solid/surface
//! distances come exclusively from the host's existing `measure_objects`
//! OCCT query; zero distance means touching/overlapping, never a unified
//! or airtight solid.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

pub const MAX_PAIRS: usize = 16;
pub const DISTANCE_MAX: f64 = 1e12;
const MAX_UNITS_LEN: usize = 64;
const MAX_SESSION_LEN: usize = 256;
const MAX_FINGERPRINT_LEN: usize = 128;
const MAX_CODE_LEN: usize = 64;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pair {
    pub left: String,
    pub right: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub pairs: Vec<Pair>,
    pub threshold: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ObjectAdmission {
    pub object_id: String,
    pub exists: bool,
    pub is_mesh: bool,
    pub has_exact_shape: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DocumentPin {
    pub document_session: String,
    pub fingerprint: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PairMeasurement {
    pub left: String,
    pub right: String,
    pub available: bool,
    pub distance: Option<f64>,
    #[serde(default)]
    pub within_tolerance: Option<bool>,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReportInput {
    pub pairs: Vec<Pair>,
    pub threshold: f64,
    pub units: String,
    pub admissions: Vec<ObjectAdmission>,
    pub measurements: Vec<PairMeasurement>,
    pub before_context: DocumentPin,
    pub after_context: DocumentPin,
    #[serde(default)]
    pub cancelled: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PairReport {
    pub left: String,
    pub right: String,
    pub available: bool,
    pub distance: Option<f64>,
    pub violation: Option<bool>,
    pub within_tolerance: Option<bool>,
    pub code: Option<String>,
}

pub fn schema() -> Value {
    let uuid = json!({
        "type": "string",
        "format": "uuid",
        "minLength": 36,
        "maxLength": 36
    });
    json!({
        "type": "object",
        "properties": {
            "pairs": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_PAIRS,
                "items": {
                    "type": "object",
                    "properties": {
                        "left": uuid,
                        "right": uuid
                    },
                    "required": ["left", "right"],
                    "additionalProperties": false
                }
            },
            "threshold": {
                "type": "number",
                "minimum": 0,
                "maximum": DISTANCE_MAX
            }
        },
        "required": ["pairs", "threshold"],
        "additionalProperties": false
    })
}

fn canonical_pair_key(left: &str, right: &str) -> (String, String) {
    let l = left.to_ascii_lowercase();
    let r = right.to_ascii_lowercase();
    if l <= r { (l, r) } else { (r, l) }
}

fn validate_threshold(threshold: f64) -> Result<(), &'static str> {
    if !threshold.is_finite() {
        return Err("nonfinite_clearance_threshold");
    }
    if !(0.0..=DISTANCE_MAX).contains(&threshold) {
        return Err("invalid_clearance_threshold");
    }
    Ok(())
}

pub fn validate_request(request: &Request) -> Result<(), &'static str> {
    validate_threshold(request.threshold)?;
    if request.pairs.is_empty() {
        return Err("empty_clearance_pairs");
    }
    if request.pairs.len() > MAX_PAIRS {
        return Err("clearance_pair_limit");
    }
    let mut seen = HashSet::with_capacity(request.pairs.len());
    for pair in &request.pairs {
        if !crate::catalog::uuid(&pair.left) || !crate::catalog::uuid(&pair.right) {
            return Err("invalid_clearance_arguments");
        }
        if pair.left.eq_ignore_ascii_case(&pair.right) {
            return Err("self_pair_not_allowed");
        }
        if !seen.insert(canonical_pair_key(&pair.left, &pair.right)) {
            return Err("duplicate_pair_not_allowed");
        }
    }
    Ok(())
}

pub fn validate(args: &Map<String, Value>) -> Result<Request, &'static str> {
    if args.len() != 2 || !args.contains_key("pairs") || !args.contains_key("threshold") {
        return Err("invalid_clearance_arguments");
    }
    let threshold = args
        .get("threshold")
        .and_then(Value::as_f64)
        .ok_or("invalid_clearance_threshold")?;
    validate_threshold(threshold)?;

    let raw_pairs = args
        .get("pairs")
        .and_then(Value::as_array)
        .ok_or("invalid_clearance_arguments")?;
    if raw_pairs.is_empty() {
        return Err("empty_clearance_pairs");
    }
    if raw_pairs.len() > MAX_PAIRS {
        return Err("clearance_pair_limit");
    }

    let mut pairs = Vec::with_capacity(raw_pairs.len());
    for entry in raw_pairs {
        let obj = entry.as_object().ok_or("invalid_clearance_arguments")?;
        if obj.len() != 2 {
            return Err("invalid_clearance_arguments");
        }
        let left = obj
            .get("left")
            .and_then(Value::as_str)
            .ok_or("invalid_clearance_arguments")?;
        let right = obj
            .get("right")
            .and_then(Value::as_str)
            .ok_or("invalid_clearance_arguments")?;
        pairs.push(Pair {
            left: left.to_owned(),
            right: right.to_owned(),
        });
    }

    let request = Request { pairs, threshold };
    validate_request(&request)?;
    Ok(request)
}

pub fn distinct_object_ids(pairs: &[Pair]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    for pair in pairs {
        for id in [&pair.left, &pair.right] {
            if seen.insert(id.to_ascii_lowercase()) {
                ordered.push(id.clone());
            }
        }
    }
    ordered
}

/// Admit all requested objects BEFORE evaluating any pair measurement.
/// Missing objects, unsupported meshes, and geometry without exact shapes
/// refuse by name before pair evaluation begins.
pub fn admit_objects(
    request: &Request,
    admissions: &[ObjectAdmission],
) -> Result<Vec<String>, &'static str> {
    validate_request(request)?;
    let required = distinct_object_ids(&request.pairs);
    let mut by_id = HashMap::with_capacity(admissions.len());
    for entry in admissions {
        if !crate::catalog::uuid(&entry.object_id) {
            return Err("invalid_clearance_admission");
        }
        let key = entry.object_id.to_ascii_lowercase();
        if by_id.insert(key, entry).is_some() {
            return Err("duplicate_clearance_admission");
        }
    }
    for id in &required {
        let key = id.to_ascii_lowercase();
        let Some(entry) = by_id.get(&key) else {
            return Err("object_not_found");
        };
        if !entry.exists {
            return Err("object_not_found");
        }
        if entry.is_mesh {
            return Err("unsupported_mesh");
        }
        if !entry.has_exact_shape {
            return Err("exact_shape_required");
        }
    }
    Ok(required)
}

fn validate_pin(pin: &DocumentPin) -> Result<(), &'static str> {
    if pin.document_session.is_empty()
        || pin.document_session.len() > MAX_SESSION_LEN
        || pin.document_session.bytes().any(|b| b < 0x20 || b == 0x7f)
        || pin.fingerprint.is_empty()
        || pin.fingerprint.len() > MAX_FINGERPRINT_LEN
        || pin.fingerprint.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err("invalid_document_context");
    }
    Ok(())
}

fn validate_units(units: &str) -> Result<(), &'static str> {
    if units.is_empty()
        || units.len() > MAX_UNITS_LEN
        || !units.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
    {
        return Err("invalid_units");
    }
    Ok(())
}

fn sanitize_code(code: Option<&str>) -> Result<String, &'static str> {
    let raw = code.unwrap_or("pair_measurement_unavailable");
    if raw.is_empty()
        || raw.len() > MAX_CODE_LEN
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("invalid_measurement_code");
    }
    Ok(raw.to_owned())
}

/// Convert one admitted pair's exact measurement outcome into a report row.
/// An unavailable pair after admission MUST preserve `distance = None` and
/// `violation = None`; it never fabricates `distance = 0` or a violation.
pub fn convert_pair_result(
    pair: &Pair,
    measurement: &PairMeasurement,
    threshold: f64,
) -> Result<PairReport, &'static str> {
    if !measurement.left.eq_ignore_ascii_case(&pair.left)
        || !measurement.right.eq_ignore_ascii_case(&pair.right)
    {
        return Err("measurement_pair_mismatch");
    }
    if !measurement.available {
        return Ok(PairReport {
            left: pair.left.clone(),
            right: pair.right.clone(),
            available: false,
            distance: None,
            violation: None,
            within_tolerance: None,
            code: Some(sanitize_code(measurement.code.as_deref())?),
        });
    }
    let Some(distance) = measurement.distance else {
        return Err("invalid_measurement_distance");
    };
    if !distance.is_finite() || !(0.0..=DISTANCE_MAX).contains(&distance) {
        return Err("invalid_measurement_distance");
    }
    Ok(PairReport {
        left: pair.left.clone(),
        right: pair.right.clone(),
        available: true,
        distance: Some(distance),
        violation: Some(distance < threshold),
        within_tolerance: measurement.within_tolerance,
        code: None,
    })
}

pub fn build_report(input: &ReportInput) -> Result<Value, &'static str> {
    if input.cancelled {
        return Err("clearance_report_cancelled");
    }
    validate_pin(&input.before_context)?;
    validate_pin(&input.after_context)?;
    if input.before_context != input.after_context {
        return Err("stale_document_context");
    }
    validate_units(&input.units)?;

    let request = Request {
        pairs: input.pairs.clone(),
        threshold: input.threshold,
    };
    admit_objects(&request, &input.admissions)?;

    if input.measurements.len() != input.pairs.len() {
        return Err("measurement_pair_mismatch");
    }

    let mut rows = Vec::with_capacity(input.pairs.len());
    for (pair, measurement) in input.pairs.iter().zip(&input.measurements) {
        rows.push(convert_pair_result(pair, measurement, input.threshold)?);
    }

    let unavailable_count = rows.iter().filter(|row| !row.available).count();
    let incomplete = unavailable_count > 0;
    let complete = !incomplete;
    let violation_count = rows
        .iter()
        .filter(|row| row.violation == Some(true))
        .count();
    let distances: Vec<Option<f64>> = rows.iter().map(|row| row.distance).collect();
    let violations: Vec<Option<bool>> = rows.iter().map(|row| row.violation).collect();

    Ok(json!({
        "available": true,
        "complete": complete,
        "incomplete": incomplete,
        "threshold": input.threshold,
        "units": input.units,
        "pairs": rows,
        "distances": distances,
        "violations": violations,
        "violation_count": violation_count,
        "unavailable_count": unavailable_count,
        "geometry_changed": false,
        "unified_solid_verified": false,
        "zero_distance_semantics": "contact_or_overlap_never_fused_or_airtight",
        "method": "occt_exact_shape_distance",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "00000000-0000-0000-0000-000000000001";
    const B: &str = "00000000-0000-0000-0000-000000000002";
    const C: &str = "00000000-0000-0000-0000-000000000003";

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn schema_enforces_bounded_pairs_and_threshold() {
        let s = schema();
        assert_eq!(s["additionalProperties"], false);
        assert_eq!(s["properties"]["pairs"]["minItems"], 1);
        assert_eq!(s["properties"]["pairs"]["maxItems"], MAX_PAIRS);
        assert_eq!(s["properties"]["threshold"]["minimum"], 0);
        assert_eq!(
            s["properties"]["pairs"]["items"]["additionalProperties"],
            false
        );
    }

    #[test]
    fn validate_rejects_self_duplicate_overflow_and_bad_threshold() {
        assert_eq!(
            validate(&map(
                json!({"pairs":[{"left":A,"right":A}],"threshold":2.0})
            ))
            .unwrap_err(),
            "self_pair_not_allowed"
        );
        assert_eq!(
            validate(&map(
                json!({"pairs":[{"left":A,"right":B},{"left":B,"right":A}],"threshold":2.0})
            ))
            .unwrap_err(),
            "duplicate_pair_not_allowed"
        );
        assert_eq!(
            validate(&map(json!({"pairs":[],"threshold":2.0}))).unwrap_err(),
            "empty_clearance_pairs"
        );
        assert_eq!(
            validate(&map(
                json!({"pairs":[{"left":A,"right":B}],"threshold":-0.1})
            ))
            .unwrap_err(),
            "invalid_clearance_threshold"
        );
        assert_eq!(
            validate_request(&Request {
                pairs: vec![Pair {
                    left: A.into(),
                    right: B.into(),
                }],
                threshold: f64::NAN,
            })
            .unwrap_err(),
            "nonfinite_clearance_threshold"
        );
        assert_eq!(
            validate_request(&Request {
                pairs: vec![Pair {
                    left: A.into(),
                    right: B.into(),
                }],
                threshold: f64::INFINITY,
            })
            .unwrap_err(),
            "nonfinite_clearance_threshold"
        );
        assert_eq!(
            validate(&map(
                json!({"pairs":[{"left":A,"right":B}],"threshold":2.0,"extra":1})
            ))
            .unwrap_err(),
            "invalid_clearance_arguments"
        );
        let req = validate(&map(json!({
            "pairs":[{"left":A,"right":B},{"left":A,"right":C},{"left":B,"right":C}],
            "threshold":2.0
        })))
        .unwrap();
        assert_eq!(req.pairs.len(), 3);
        assert_eq!(req.threshold, 2.0);
    }
}
