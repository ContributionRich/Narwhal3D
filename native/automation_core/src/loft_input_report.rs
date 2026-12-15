//! Read-only loft input preparation report for 2..16 explicit curve UUIDs.
//!
//! OURS: Validates section UUID arguments, preserves owner-specified section
//! order without reordering or auto-reversing, summarizes per-curve endpoints,
//! closure, degree and bounded normalized-domain sample orientation evidence,
//! flags mixed open/closed sections and unavailable detail, and pins each
//! report to the local encoded-document fingerprint without disclosing the raw
//! digest to providers. Never modifies geometry, drafts, seams or approvals.

use crate::catalog;
use crate::modeling::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};

pub const MIN_SECTIONS: usize = 2;
pub const MAX_SECTIONS: usize = 16;
pub const MIN_SAMPLES: usize = 8;
pub const MAX_SAMPLES: usize = 64;
pub const DEFAULT_SAMPLE_COUNT: usize = 16;
pub const MAX_STORED_PINS: usize = 64;

const EPSILON: f64 = 1e-12;
const ALIGNMENT_THRESHOLD: f64 = 0.25;

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "sections": {
                "type": "array",
                "minItems": MIN_SECTIONS,
                "maxItems": MAX_SECTIONS,
                "uniqueItems": true,
                "items": {
                    "type": "string",
                    "format": "uuid",
                    "minLength": 36,
                    "maxLength": 36
                }
            },
            "sample_count": {
                "type": "integer",
                "minimum": MIN_SAMPLES,
                "maximum": MAX_SAMPLES
            }
        },
        "required": ["sections"],
        "additionalProperties": false
    })
}

pub fn validate_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args
        .keys()
        .any(|key| key != "sections" && key != "sample_count")
    {
        return Err("invalid_loft_input_report_arguments");
    }
    let sections = args
        .get("sections")
        .and_then(Value::as_array)
        .ok_or("invalid_loft_input_report_arguments")?;
    if !(MIN_SECTIONS..=MAX_SECTIONS).contains(&sections.len()) {
        return Err("invalid_loft_input_report_arguments");
    }
    let mut seen = HashSet::with_capacity(sections.len());
    for entry in sections {
        let Some(id) = entry.as_str() else {
            return Err("invalid_loft_input_report_arguments");
        };
        if !catalog::uuid(id) || !seen.insert(id.to_ascii_lowercase()) {
            return Err("invalid_loft_input_report_arguments");
        }
    }
    if let Some(count_val) = args.get("sample_count") {
        let Some(count) = count_val.as_u64() else {
            return Err("invalid_loft_input_report_arguments");
        };
        if !(MIN_SAMPLES as u64..=MAX_SAMPLES as u64).contains(&count) {
            return Err("invalid_loft_input_report_arguments");
        }
    }
    Ok(())
}

pub fn parse_args(args: &Map<String, Value>) -> Result<(Vec<String>, usize), &'static str> {
    validate_args(args)?;
    let sections = args
        .get("sections")
        .and_then(Value::as_array)
        .ok_or("invalid_loft_input_report_arguments")?
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .map(str::to_owned)
                .ok_or("invalid_loft_input_report_arguments")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let sample_count = match args.get("sample_count") {
        Some(v) => {
            let n = v.as_u64().ok_or("invalid_loft_input_report_arguments")?;
            usize::try_from(n).map_err(|_| "invalid_loft_input_report_arguments")?
        }
        None => DEFAULT_SAMPLE_COUNT,
    };
    Ok((sections, sample_count))
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CurveSample {
    pub fraction: f64,
    pub point: [f64; 3],
    pub tangent: [f64; 3],
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SectionObservation {
    pub object_id: String,
    pub found: bool,
    #[serde(default)]
    pub proxy_only: bool,
    #[serde(default)]
    pub geometry_type: Option<String>,
    #[serde(default)]
    pub is_curve: bool,
    #[serde(default)]
    pub valid: bool,
    #[serde(default)]
    pub closed: Option<bool>,
    #[serde(default)]
    pub planar: Option<bool>,
    #[serde(default)]
    pub degree: Option<u32>,
    #[serde(default)]
    pub control_point_count: Option<u64>,
    #[serde(default)]
    pub detail_unavailable: bool,
    #[serde(default)]
    pub detail_unavailable_reason: Option<String>,
    #[serde(default)]
    pub samples: Vec<CurveSample>,
}

/// Local-only document context pin. Kept inside Rust; raw local digest is never
/// serialized into provider-facing tool results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalDocumentPin {
    document_session: String,
    fingerprint: String,
    section_order: Vec<String>,
}

impl LocalDocumentPin {
    pub fn section_order(&self) -> &[String] {
        &self.section_order
    }

    pub fn verify_fresh(&self, current: &Context) -> Result<(), &'static str> {
        validate_read_context(current)?;
        if current.document_session != self.document_session
            || current.fingerprint != self.fingerprint
        {
            return Err("loft_input_report_stale");
        }
        Ok(())
    }
}

/// Built report paired with its local-only document pin.
#[derive(Clone, Debug)]
pub struct PinnedLoftInputReport {
    pub report: Value,
    pin: LocalDocumentPin,
}

impl PinnedLoftInputReport {
    pub fn pin(&self) -> &LocalDocumentPin {
        &self.pin
    }

    pub fn verify_fresh(&self, current: &Context) -> Result<(), &'static str> {
        self.pin.verify_fresh(current)
    }
}

/// Session-scoped bounded store of local document pins for loft input reports.
#[derive(Default)]
pub struct ReportPinStore {
    next_serial: u64,
    pins: BTreeMap<String, LocalDocumentPin>,
}

impl ReportPinStore {
    pub fn record(&mut self, pin: LocalDocumentPin) -> String {
        self.next_serial = self.next_serial.saturating_add(1);
        let id = format!("loft_report_{}", self.next_serial);
        if self.pins.len() >= MAX_STORED_PINS
            && let Some(oldest) = self.pins.keys().next().cloned()
        {
            self.pins.remove(&oldest);
        }
        self.pins.insert(id.clone(), pin);
        id
    }

    pub fn verify_fresh(&self, report_id: &str, current: &Context) -> Result<(), &'static str> {
        let Some(pin) = self.pins.get(report_id) else {
            return Err("loft_input_report_stale");
        };
        pin.verify_fresh(current)
    }

    pub fn clear(&mut self) {
        self.pins.clear();
    }

    pub fn len(&self) -> usize {
        self.pins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
    }
}

fn validate_read_context(ctx: &Context) -> Result<(), &'static str> {
    if ctx.document_session.is_empty()
        || ctx.document_session.len() > 256
        || ctx.fingerprint.len() != 64
        || !ctx.fingerprint.bytes().all(|c| c.is_ascii_hexdigit())
        || ctx.units.is_empty()
        || ctx.units.len() > 64
        || !ctx.tolerance.is_finite()
        || ctx.tolerance <= 0.0
    {
        return Err("loft_input_report_context_unavailable");
    }
    Ok(())
}

fn finite3(v: [f64; 3]) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm3(v: [f64; 3]) -> f64 {
    dot3(v, v).sqrt()
}

fn normalize3(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = norm3(v);
    if !len.is_finite() || len <= EPSILON {
        None
    } else {
        Some([v[0] / len, v[1] / len, v[2] / len])
    }
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    norm3(sub3(a, b))
}

fn sampled_loop_axis(samples: &[CurveSample]) -> Option<[f64; 3]> {
    if samples.len() < 3 {
        return None;
    }
    let n = samples.len() as f64;
    let mut centroid = [0.0_f64; 3];
    for s in samples {
        centroid[0] += s.point[0];
        centroid[1] += s.point[1];
        centroid[2] += s.point[2];
    }
    centroid[0] /= n;
    centroid[1] /= n;
    centroid[2] /= n;
    let mut area_vec = [0.0_f64; 3];
    for pair in samples.windows(2) {
        if let (Some(a), Some(b)) = (pair.first(), pair.get(1)) {
            let va = sub3(a.point, centroid);
            let vb = sub3(b.point, centroid);
            let c = cross3(va, vb);
            area_vec[0] += 0.5 * c[0];
            area_vec[1] += 0.5 * c[1];
            area_vec[2] += 0.5 * c[2];
        }
    }
    normalize3(area_vec)
}

struct AnalyzedSection {
    object_id: String,
    closed: bool,
    start_point: [f64; 3],
    end_point: [f64; 3],
    unit_chord: Option<[f64; 3]>,
    start_tangent: Option<[f64; 3]>,
    unit_tangents: Vec<Option<[f64; 3]>>,
    loop_axis: Option<[f64; 3]>,
    detail_unavailable: bool,
    report_json: Value,
}

fn validate_and_analyze_section(
    expected_id: &str,
    sample_count: usize,
    obs: &SectionObservation,
) -> Result<AnalyzedSection, &'static str> {
    if obs.object_id != expected_id {
        return Err("invalid_loft_input_report_observations");
    }
    if !obs.found {
        return Err("curve_not_found");
    }
    if obs.proxy_only {
        return Err("proxy_only_shape_refused");
    }
    if !obs.is_curve || !obs.valid {
        return Err("exact_curve_required");
    }
    let closed = obs.closed.ok_or("curve_inspection_unavailable")?;
    let degree = obs.degree.ok_or("curve_inspection_unavailable")?;
    if degree == 0 {
        return Err("curve_inspection_unavailable");
    }
    if obs.samples.len() != sample_count
        || !(MIN_SAMPLES..=MAX_SAMPLES).contains(&obs.samples.len())
    {
        return Err("invalid_curve_samples");
    }
    let first = obs.samples.first().ok_or("invalid_curve_samples")?;
    let last = obs.samples.last().ok_or("invalid_curve_samples")?;
    if !first.fraction.is_finite()
        || !last.fraction.is_finite()
        || first.fraction.abs() > 1e-9
        || (last.fraction - 1.0).abs() > 1e-9
    {
        return Err("invalid_curve_samples");
    }
    let mut prev_fraction = -1.0_f64;
    let mut unit_tangents = Vec::with_capacity(obs.samples.len());
    let mut tangent_sum = [0.0_f64; 3];
    let mut degenerate_tangents = 0usize;
    for sample in &obs.samples {
        if !sample.fraction.is_finite()
            || sample.fraction < 0.0
            || sample.fraction > 1.0
            || sample.fraction <= prev_fraction
            || !finite3(sample.point)
            || !finite3(sample.tangent)
        {
            return Err("invalid_curve_samples");
        }
        prev_fraction = sample.fraction;
        match normalize3(sample.tangent) {
            Some(ut) => {
                tangent_sum[0] += ut[0];
                tangent_sum[1] += ut[1];
                tangent_sum[2] += ut[2];
                unit_tangents.push(Some(ut));
            }
            None => {
                degenerate_tangents += 1;
                unit_tangents.push(None);
            }
        }
    }

    let start_point = first.point;
    let end_point = last.point;
    let chord = sub3(end_point, start_point);
    let chord_length = norm3(chord);
    let unit_chord = normalize3(chord);
    let start_tangent = unit_tangents.first().copied().flatten();
    let end_tangent = unit_tangents.last().copied().flatten();
    let mean_sample_tangent = normalize3(tangent_sum);
    let loop_axis = if closed {
        sampled_loop_axis(&obs.samples)
    } else {
        None
    };

    let mut unavailable_reasons: Vec<String> = Vec::new();
    if obs.detail_unavailable {
        unavailable_reasons.push(
            obs.detail_unavailable_reason
                .clone()
                .unwrap_or_else(|| "curve_detail_unavailable".to_owned()),
        );
    }
    if obs.planar.is_none() {
        unavailable_reasons.push("planarity_unavailable".to_owned());
    }
    if obs.control_point_count.is_none() {
        unavailable_reasons.push("control_point_count_unavailable".to_owned());
    }
    if start_tangent.is_none() || end_tangent.is_none() || degenerate_tangents > 0 {
        unavailable_reasons.push("degenerate_sample_tangent".to_owned());
    }
    if closed && loop_axis.is_none() {
        unavailable_reasons.push("closed_loop_axis_unavailable".to_owned());
    }
    let detail_unavailable = !unavailable_reasons.is_empty();

    let orientation_evidence = if closed {
        json!({
            "basis": "seam_dependent_sampled_tangent",
            "seam_dependent": true,
            "canonical_orientation_guessed": false,
            "seam_tangent": start_tangent,
            "end_tangent": end_tangent,
            "sampled_loop_axis": loop_axis,
            "sampled_approx": true
        })
    } else {
        json!({
            "basis": "endpoints_and_sampled_tangents",
            "seam_dependent": false,
            "canonical_orientation_guessed": false,
            "start_tangent": start_tangent,
            "end_tangent": end_tangent,
            "mean_sample_tangent": mean_sample_tangent,
            "chord_length": chord_length,
            "unit_chord": unit_chord,
            "sampled_approx": true
        })
    };

    let mut report_obj = json!({
        "object_id": obs.object_id,
        "geometry_type": obs.geometry_type,
        "closed": closed,
        "planar": obs.planar,
        "degree": degree,
        "control_point_count": obs.control_point_count,
        "start_point": start_point,
        "end_point": end_point,
        "orientation_evidence": orientation_evidence,
        "detail_unavailable": detail_unavailable,
    });
    if detail_unavailable && let Some(map) = report_obj.as_object_mut() {
        map.insert(
            "detail_unavailable_reasons".into(),
            json!(unavailable_reasons),
        );
    }
    let report_json = report_obj;

    Ok(AnalyzedSection {
        object_id: obs.object_id.clone(),
        closed,
        start_point,
        end_point,
        unit_chord,
        start_tangent,
        unit_tangents,
        loop_axis,
        detail_unavailable,
        report_json,
    })
}

fn compare_adjacent(
    left_index: usize,
    right_index: usize,
    left: &AnalyzedSection,
    right: &AnalyzedSection,
) -> (Value, bool) {
    if left.closed != right.closed {
        return (
            json!({
                "from_index": left_index,
                "to_index": right_index,
                "mixed_open_closed": true,
                "seam_dependent": true,
                "canonical_orientation_guessed": false,
                "alignment_evidence": "mixed_open_closed_incomparable",
            }),
            false,
        );
    }
    if left.closed && right.closed {
        let loop_axis_dot = match (left.loop_axis, right.loop_axis) {
            (Some(a), Some(b)) => Some(dot3(a, b)),
            _ => None,
        };
        let seam_tangent_dot = match (left.start_tangent, right.start_tangent) {
            (Some(a), Some(b)) => Some(dot3(a, b)),
            _ => None,
        };
        let (alignment, opposing) = match loop_axis_dot.or(seam_tangent_dot) {
            Some(d) if d < -ALIGNMENT_THRESHOLD => ("seam_dependent_opposing_evidence", true),
            Some(d) if d > ALIGNMENT_THRESHOLD => ("seam_dependent_aligned_evidence", false),
            Some(_) => ("seam_dependent_ambiguous_evidence", false),
            None => ("unavailable", false),
        };
        return (
            json!({
                "from_index": left_index,
                "to_index": right_index,
                "mixed_open_closed": false,
                "seam_dependent": true,
                "canonical_orientation_guessed": false,
                "seam_distance": dist3(left.start_point, right.start_point),
                "seam_tangent_dot": seam_tangent_dot,
                "sampled_loop_axis_dot": loop_axis_dot,
                "alignment_evidence": alignment,
            }),
            opposing,
        );
    }

    // Both open curves.
    let chord_dot = match (left.unit_chord, right.unit_chord) {
        (Some(a), Some(b)) => Some(dot3(a, b)),
        _ => None,
    };
    let mut dot_sum = 0.0_f64;
    let mut dot_count = 0usize;
    for (ta, tb) in left.unit_tangents.iter().zip(right.unit_tangents.iter()) {
        if let (Some(a), Some(b)) = (ta, tb) {
            dot_sum += dot3(*a, *b);
            dot_count += 1;
        }
    }
    let sample_tangent_alignment = if dot_count > 0 {
        Some(dot_sum / dot_count as f64)
    } else {
        None
    };
    let direct_endpoint_distance =
        dist3(left.start_point, right.start_point) + dist3(left.end_point, right.end_point);
    let swapped_endpoint_distance =
        dist3(left.start_point, right.end_point) + dist3(left.end_point, right.start_point);

    let (alignment, opposing) = match (chord_dot, sample_tangent_alignment) {
        (Some(cd), _) if cd < -ALIGNMENT_THRESHOLD => ("opposing_direction_evidence", true),
        (_, Some(td)) if td < -ALIGNMENT_THRESHOLD => ("opposing_direction_evidence", true),
        (Some(cd), Some(td)) if cd > ALIGNMENT_THRESHOLD && td > ALIGNMENT_THRESHOLD => {
            ("aligned_direction_evidence", false)
        }
        (None, None) => ("unavailable", false),
        _ => ("ambiguous_or_orthogonal_direction_evidence", false),
    };

    (
        json!({
            "from_index": left_index,
            "to_index": right_index,
            "mixed_open_closed": false,
            "seam_dependent": false,
            "canonical_orientation_guessed": false,
            "chord_dot": chord_dot,
            "sample_tangent_alignment": sample_tangent_alignment,
            "direct_endpoint_distance": direct_endpoint_distance,
            "swapped_endpoint_distance": swapped_endpoint_distance,
            "alignment_evidence": alignment,
        }),
        opposing,
    )
}

/// Build a read-only loft input preparation report pinned to the local encoded
/// document context. Preserves owner-specified UUID order verbatim.
pub fn build_report(
    requested_sections: &[String],
    sample_count: usize,
    before: &Context,
    after: &Context,
    observations: &[SectionObservation],
) -> Result<PinnedLoftInputReport, &'static str> {
    validate_read_context(before)?;
    validate_read_context(after)?;
    if before.document_session != after.document_session || before.fingerprint != after.fingerprint
    {
        return Err("loft_input_report_context_stale");
    }
    if !(MIN_SECTIONS..=MAX_SECTIONS).contains(&requested_sections.len())
        || !(MIN_SAMPLES..=MAX_SAMPLES).contains(&sample_count)
    {
        return Err("invalid_loft_input_report_arguments");
    }
    let mut seen = HashSet::with_capacity(requested_sections.len());
    for id in requested_sections {
        if !catalog::uuid(id) || !seen.insert(id.to_ascii_lowercase()) {
            return Err("invalid_loft_input_report_arguments");
        }
    }
    if observations.len() != requested_sections.len() {
        return Err("invalid_loft_input_report_observations");
    }

    // Preserve owner-specified section order verbatim (never sort or reorder).
    let mut analyzed = Vec::with_capacity(requested_sections.len());
    for (expected_id, obs) in requested_sections.iter().zip(observations.iter()) {
        analyzed.push(validate_and_analyze_section(
            expected_id,
            sample_count,
            obs,
        )?);
    }

    let section_order: Vec<String> = analyzed.iter().map(|s| s.object_id.clone()).collect();
    let any_open = analyzed.iter().any(|s| !s.closed);
    let any_closed = analyzed.iter().any(|s| s.closed);
    let mixed_open_closed = any_open && any_closed;

    let unavailable_detail_sections: Vec<String> = analyzed
        .iter()
        .filter(|s| s.detail_unavailable)
        .map(|s| s.object_id.clone())
        .collect();
    let has_unavailable_detail = !unavailable_detail_sections.is_empty();

    let mut adjacent_pairs = Vec::with_capacity(analyzed.len().saturating_sub(1));
    let mut has_opposing_direction_evidence = false;
    for (idx, pair) in analyzed.windows(2).enumerate() {
        if let (Some(left), Some(right)) = (pair.first(), pair.get(1)) {
            let (pair_json, opposing) = compare_adjacent(idx, idx + 1, left, right);
            if opposing {
                has_opposing_direction_evidence = true;
            }
            adjacent_pairs.push(pair_json);
        }
    }

    let mut flags: Vec<&'static str> = Vec::new();
    if mixed_open_closed {
        flags.push("mixed_open_closed_sections");
    }
    if has_opposing_direction_evidence {
        flags.push("opposing_direction_evidence");
    }
    if has_unavailable_detail {
        flags.push("unavailable_curve_detail");
    }
    if any_closed {
        flags.push("closed_section_seam_dependent");
    }

    let sections_json: Vec<Value> = analyzed.into_iter().map(|s| s.report_json).collect();

    let report = json!({
        "available": true,
        "read_only": true,
        "section_order": section_order,
        "section_count": sections_json.len(),
        "sample_count": sample_count,
        "parameterization": "normalized_curve_domain_not_arc_length",
        "units": before.units,
        "mixed_open_closed": mixed_open_closed,
        "has_opposing_direction_evidence": has_opposing_direction_evidence,
        "has_unavailable_detail": has_unavailable_detail,
        "unavailable_detail_sections": unavailable_detail_sections,
        "flags": flags,
        "sections": sections_json,
        "adjacent_pairs": adjacent_pairs,
        "geometry_changed": false,
        "auto_reversed": false,
        "reordered": false,
        "seams_moved": false,
        "loft_attempted": false,
        "loft_succeeded": false,
        "draft_modified": false,
        "loft_options_approved": false,
        "document_context_pinned": true,
        "raw_digest_disclosed": false,
    });

    let pin = LocalDocumentPin {
        document_session: before.document_session.clone(),
        fingerprint: before.fingerprint.clone(),
        section_order,
    };

    Ok(PinnedLoftInputReport { report, pin })
}
