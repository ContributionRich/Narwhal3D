// SPDX-License-Identifier: GPL-3.0-or-later
//! Selected-edge bevel (fillet/chamfer) schema validation, revision pinning,
//! and receipt verification.
//!
//! Rust owns schema bounds (`1..=256`), source-revision validation,
//! deduplication, out-of-range/stale refusal codes, and analytic face-type /
//! recipe receipt verification. Host Python only translates the validated plan
//! to OCCT's `BRepFilletAPI` through `bridge.bevel_edges_occt`.

use crate::catalog;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const MAX_BEVEL_EDGES: usize = 256;
const MAX_COORDINATE: f64 = 1e6;
const MAX_REVISION_LEN: usize = 256;
const MAX_FACE_TYPE_KEYS: usize = 32;

const CURVED_ANALYTIC_SURFACES: [&str; 9] = [
    "CYLINDER",
    "TORUS",
    "SPHERE",
    "CONE",
    "BSPLINE",
    "NURBS",
    "REVOLUTION",
    "EXTRUSION",
    "OFFSET",
];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BevelEdgeRef {
    pub edge_index: u32,
    pub source_revision: String,
}

/// Reject an explicit `"edges": null` at deserialization time so callers cannot
/// accidentally trigger all-edge beveling via `null`; only omitting `edges`
/// selects all edges.
pub(crate) fn reject_null_bevel_edges<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<BevelEdgeRef>>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Vec<BevelEdgeRef>>::deserialize(deserializer)?;
    match value {
        Some(edges) => Ok(Some(edges)),
        None => Err(serde::de::Error::custom(
            "bevel edges must be an array of 1..=256 edge references when provided",
        )),
    }
}

pub fn valid_source_revision(rev: &str) -> bool {
    !rev.is_empty()
        && rev.len() <= MAX_REVISION_LEN
        && rev
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':'))
}

fn valid_bevel_size(size: f64, tolerance: f64) -> bool {
    let min_size = if tolerance.is_finite() && tolerance > 0.0 {
        tolerance.max(1e-9)
    } else {
        1e-9
    };
    size.is_finite() && size.abs() <= MAX_COORDINATE && size > min_size
}

/// Validate an `Action::Bevel` step statically (size, edge count bounds,
/// deduplication, revision token syntax, and source UUID requirement for
/// selected-edge bevels).
pub fn validate_bevel_step(
    source: &str,
    size: f64,
    edges: Option<&[BevelEdgeRef]>,
    tolerance: f64,
) -> Result<(), &'static str> {
    if !valid_bevel_size(size, tolerance) {
        return Err("invalid_bevel_size");
    }
    let Some(edge_refs) = edges else {
        return Ok(());
    };
    if edge_refs.is_empty() {
        return Err("bevel_edges_empty");
    }
    if edge_refs.len() > MAX_BEVEL_EDGES {
        return Err("bevel_edges_limit");
    }
    if !catalog::uuid(source) {
        return Err("bevel_selected_edges_require_existing_source");
    }
    let mut seen = HashSet::with_capacity(edge_refs.len());
    let mut pinned_revision: Option<&str> = None;
    for edge_ref in edge_refs {
        if edge_ref.edge_index == 0 || edge_ref.edge_index > i32::MAX as u32 {
            return Err("unknown_bevel_edge_index");
        }
        if !valid_source_revision(&edge_ref.source_revision) {
            return Err("invalid_bevel_source_revision");
        }
        match pinned_revision {
            None => pinned_revision = Some(edge_ref.source_revision.as_str()),
            Some(expected) if expected != edge_ref.source_revision => {
                return Err("stale_bevel_source_revision");
            }
            Some(_) => {}
        }
        if !seen.insert(edge_ref.edge_index) {
            return Err("duplicate_bevel_edge");
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BevelEdgePlanRequest {
    pub source_id: String,
    pub size: f64,
    pub chamfer: bool,
    pub tolerance: f64,
    #[serde(default)]
    pub current_revision: Option<String>,
    pub edge_count: usize,
    #[serde(default)]
    pub available_indices: Option<Vec<u32>>,
    #[serde(default, deserialize_with = "reject_null_bevel_edges")]
    pub edges: Option<Vec<BevelEdgeRef>>,
}

/// Validate live host revision and OCCT edge bounds before calling the OCCT
/// bevel producer. Stale revisions and out-of-range edge indices are refused by
/// name and never widened to all edges.
pub fn plan_bevel_edges(req: &BevelEdgePlanRequest) -> Result<Value, &'static str> {
    if !req.tolerance.is_finite() || req.tolerance <= 0.0 {
        return Err("invalid_tolerance");
    }
    validate_bevel_step(
        &req.source_id,
        req.size,
        req.edges.as_deref(),
        req.tolerance,
    )?;
    let available_set = match req.available_indices.as_deref() {
        Some(available) => {
            let set: BTreeSet<u32> = available
                .iter()
                .copied()
                .filter(|&idx| idx > 0 && idx <= i32::MAX as u32)
                .collect();
            if set.is_empty() {
                return Err("unknown_bevel_edge_index");
            }
            Some(set)
        }
        None => {
            if req.edge_count == 0 {
                return Err("unknown_bevel_edge_index");
            }
            None
        }
    };
    let Some(edge_refs) = req.edges.as_deref() else {
        return Ok(json!({
            "status": "bevel_plan",
            "mode": "all_edges",
            "source_id": req.source_id.to_ascii_lowercase(),
            "edge_indices": Value::Null,
            "chamfer": req.chamfer,
            "size": req.size,
        }));
    };
    let Some(live_rev) = req.current_revision.as_deref() else {
        return Err("stale_bevel_source_revision");
    };
    if !valid_source_revision(live_rev) {
        return Err("stale_bevel_source_revision");
    }
    let mut indices = BTreeSet::new();
    for edge_ref in edge_refs {
        if edge_ref.source_revision != live_rev {
            return Err("stale_bevel_source_revision");
        }
        if let Some(ref set) = available_set {
            if !set.contains(&edge_ref.edge_index) {
                return Err("unknown_bevel_edge_index");
            }
        } else if (edge_ref.edge_index as usize) > req.edge_count {
            return Err("unknown_bevel_edge_index");
        }
        indices.insert(edge_ref.edge_index);
    }
    let sorted_indices: Vec<u32> = indices.into_iter().collect();
    Ok(json!({
        "status": "bevel_plan",
        "mode": "selected_edges",
        "source_id": req.source_id.to_ascii_lowercase(),
        "source_revision": live_rev,
        "edge_indices": sorted_indices,
        "chamfer": req.chamfer,
        "size": req.size,
    }))
}

fn parse_face_types(val: &Value) -> Result<BTreeMap<String, u64>, &'static str> {
    let obj = val
        .as_object()
        .ok_or("modeling_bevel_analytic_surface_unverified")?;
    if obj.is_empty() || obj.len() > MAX_FACE_TYPE_KEYS {
        return Err("modeling_bevel_analytic_surface_unverified");
    }
    let mut map: BTreeMap<String, u64> = BTreeMap::new();
    let mut total: u64 = 0;
    for (key, count_val) in obj {
        if key.is_empty()
            || key.len() > 64
            || key.chars().any(char::is_control)
            || key.eq_ignore_ascii_case("MESH")
            || key.eq_ignore_ascii_case("UNKNOWN")
        {
            return Err("modeling_bevel_analytic_surface_unverified");
        }
        let count = count_val
            .as_u64()
            .ok_or("modeling_bevel_analytic_surface_unverified")?;
        let upper = key.to_ascii_uppercase();
        let entry = map.entry(upper).or_insert(0);
        *entry = (*entry)
            .checked_add(count)
            .ok_or("modeling_bevel_analytic_surface_unverified")?;
        total = total
            .checked_add(count)
            .ok_or("modeling_bevel_analytic_surface_unverified")?;
    }
    if total == 0 {
        return Err("modeling_bevel_analytic_surface_unverified");
    }
    Ok(map)
}

/// Verify bevel receipt facts: airtight solid, persisted recipe kind, analytic
/// surface classes (never a mesh), and exact persisted `bevel_edges` matching
/// the requested selection.
pub fn verify_bevel_receipt(
    chamfer: bool,
    edges: Option<&[BevelEdgeRef]>,
    fact: &Value,
) -> Result<(), &'static str> {
    let expected_kind = if chamfer { "chamfer" } else { "fillet" };
    if let Some(kind_val) = fact.get("recipe_kind").filter(|v| !v.is_null())
        && kind_val.as_str() != Some(expected_kind)
    {
        return Err("modeling_bevel_recipe_unverified");
    }
    if let Some(face_val) = fact.get("face_types").filter(|v| !v.is_null()) {
        let faces = parse_face_types(face_val)?;
        if !chamfer
            && !CURVED_ANALYTIC_SURFACES
                .iter()
                .any(|k| faces.get(*k).is_some_and(|&c| c > 0))
        {
            return Err("modeling_bevel_analytic_surface_unverified");
        }
    }
    let Some(edge_refs) = edges else {
        return Ok(());
    };
    if fact["solid"] != true
        || fact["airtight"] != true
        || fact["volume"]
            .as_f64()
            .is_none_or(|v| !v.is_finite() || v <= 0.0)
    {
        return Err("modeling_solid_unverified");
    }
    if fact.get("recipe_kind").and_then(Value::as_str) != Some(expected_kind) {
        return Err("modeling_bevel_recipe_unverified");
    }
    let face_val = fact
        .get("face_types")
        .filter(|v| !v.is_null())
        .ok_or("modeling_bevel_analytic_surface_unverified")?;
    let faces = parse_face_types(face_val)?;
    if chamfer {
        if faces.get("PLANE").is_none_or(|&c| c == 0) {
            return Err("modeling_bevel_analytic_surface_unverified");
        }
    } else if !CURVED_ANALYTIC_SURFACES
        .iter()
        .any(|k| faces.get(*k).is_some_and(|&c| c > 0))
    {
        return Err("modeling_bevel_analytic_surface_unverified");
    }

    let expected_edges: BTreeSet<u64> = edge_refs.iter().map(|e| u64::from(e.edge_index)).collect();
    let reported_array = fact
        .get("bevel_edges")
        .and_then(Value::as_array)
        .ok_or("modeling_bevel_edges_unverified")?;
    let mut reported_edges = BTreeSet::new();
    for item in reported_array {
        let idx = item.as_u64().ok_or("modeling_bevel_edges_unverified")?;
        if idx == 0 || !reported_edges.insert(idx) {
            return Err("modeling_bevel_edges_unverified");
        }
    }
    if reported_edges != expected_edges {
        return Err("modeling_bevel_edges_unverified");
    }
    Ok(())
}

/// Verify an exact expected face-type distribution (for example
/// `{"PLANE": 6, "CYLINDER": 4}` when filleting 4 vertical edges of a box).
pub fn verify_face_types_match(
    fact: &Value,
    expected: &BTreeMap<String, u64>,
) -> Result<(), &'static str> {
    let face_val = fact
        .get("face_types")
        .filter(|v| !v.is_null())
        .ok_or("modeling_bevel_analytic_surface_unverified")?;
    let actual = parse_face_types(face_val)?;
    let expected_norm: BTreeMap<String, u64> = expected
        .iter()
        .filter(|(_, count)| **count > 0)
        .map(|(k, v)| (k.to_ascii_uppercase(), *v))
        .collect();
    if actual != expected_norm {
        return Err("modeling_bevel_analytic_surface_unverified");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC_UUID: &str = "11111111-1111-4111-8111-111111111111";
    const REV_A: &str = "docobs:1:4:0123456789abcdef0123456789abcdef";

    fn edge(idx: u32) -> BevelEdgeRef {
        BevelEdgeRef {
            edge_index: idx,
            source_revision: REV_A.into(),
        }
    }

    #[test]
    fn validates_bounds_duplicates_revisions_and_size() {
        assert_eq!(validate_bevel_step("step_a", 1.0, None, 0.001), Ok(()));
        assert_eq!(
            validate_bevel_step(
                SRC_UUID,
                1.0,
                Some(&[edge(1), edge(2), edge(3), edge(4)]),
                0.001
            ),
            Ok(())
        );
        let at_cap: Vec<BevelEdgeRef> = (1..=MAX_BEVEL_EDGES as u32).map(edge).collect();
        assert_eq!(
            validate_bevel_step(SRC_UUID, 1.0, Some(&at_cap), 0.001),
            Ok(())
        );

        let over_cap: Vec<BevelEdgeRef> = (1..=(MAX_BEVEL_EDGES as u32 + 1)).map(edge).collect();
        assert_eq!(
            validate_bevel_step(SRC_UUID, 1.0, Some(&over_cap), 0.001),
            Err("bevel_edges_limit")
        );
        assert_eq!(
            validate_bevel_step(SRC_UUID, 1.0, Some(&[]), 0.001),
            Err("bevel_edges_empty")
        );
        assert_eq!(
            validate_bevel_step(SRC_UUID, 1.0, Some(&[edge(2), edge(2)]), 0.001),
            Err("duplicate_bevel_edge")
        );
        assert_eq!(
            validate_bevel_step(SRC_UUID, 1.0, Some(&[edge(0)]), 0.001),
            Err("unknown_bevel_edge_index")
        );
        assert_eq!(
            validate_bevel_step("box_step", 1.0, Some(&[edge(1)]), 0.001),
            Err("bevel_selected_edges_require_existing_source")
        );
        for bad_size in [0.0, -0.5, f64::NAN, f64::INFINITY, 1e9] {
            assert_eq!(
                validate_bevel_step(SRC_UUID, bad_size, Some(&[edge(1)]), 0.001),
                Err("invalid_bevel_size")
            );
        }
        for bad_rev in ["", "bad rev", "../etc/passwd", "https://example.com"] {
            let bad = vec![BevelEdgeRef {
                edge_index: 1,
                source_revision: bad_rev.into(),
            }];
            assert_eq!(
                validate_bevel_step(SRC_UUID, 1.0, Some(&bad), 0.001),
                Err("invalid_bevel_source_revision")
            );
        }
        let mixed = vec![
            edge(1),
            BevelEdgeRef {
                edge_index: 2,
                source_revision: "docobs:1:5:fedcba9876543210".into(),
            },
        ];
        assert_eq!(
            validate_bevel_step(SRC_UUID, 1.0, Some(&mixed), 0.001),
            Err("stale_bevel_source_revision")
        );
    }

    #[test]
    fn plan_refuses_stale_revision_and_out_of_range_edges_without_widening() {
        let req = BevelEdgePlanRequest {
            source_id: SRC_UUID.into(),
            size: 1.0,
            chamfer: false,
            tolerance: 0.001,
            current_revision: Some(REV_A.into()),
            edge_count: 12,
            available_indices: None,
            edges: Some(vec![edge(9), edge(3), edge(6), edge(1)]),
        };
        let planned = plan_bevel_edges(&req).unwrap();
        assert_eq!(planned["mode"], "selected_edges");
        assert_eq!(planned["edge_indices"], json!([1, 3, 6, 9]));

        // Sparse non-degenerate index sets (e.g. skipped degenerate edge 3) keep exact
        // original 1-based OCCT topology indices and reject the omitted index.
        let mut sparse = req.clone();
        sparse.edge_count = 4;
        sparse.available_indices = Some(vec![1, 2, 4, 5]);
        sparse.edges = Some(vec![edge(5), edge(2)]);
        assert_eq!(
            plan_bevel_edges(&sparse).unwrap()["edge_indices"],
            json!([2, 5])
        );
        sparse.edges = Some(vec![edge(3)]);
        assert_eq!(plan_bevel_edges(&sparse), Err("unknown_bevel_edge_index"));

        let mut stale = req.clone();
        stale.current_revision = Some("docobs:1:99:deadbeef".into());
        assert_eq!(plan_bevel_edges(&stale), Err("stale_bevel_source_revision"));

        let mut missing_rev = req.clone();
        missing_rev.current_revision = None;
        assert_eq!(
            plan_bevel_edges(&missing_rev),
            Err("stale_bevel_source_revision")
        );

        let mut out_of_range = req;
        out_of_range.edges = Some(vec![edge(1), edge(13)]);
        assert_eq!(
            plan_bevel_edges(&out_of_range),
            Err("unknown_bevel_edge_index")
        );
    }

    #[test]
    fn receipt_verification_pins_selected_edges_and_analytic_faces() {
        let selected = [edge(9), edge(3), edge(6), edge(1)];
        let good_fact = json!({
            "solid": true,
            "airtight": true,
            "volume": 991.4159,
            "recipe_kind": "fillet",
            "bevel_edges": [1, 3, 6, 9],
            "face_types": {"PLANE": 6, "CYLINDER": 4}
        });
        assert_eq!(
            verify_bevel_receipt(false, Some(&selected), &good_fact),
            Ok(())
        );
        assert_eq!(
            verify_face_types_match(
                &good_fact,
                &BTreeMap::from([("PLANE".into(), 6), ("CYLINDER".into(), 4)])
            ),
            Ok(())
        );

        let all_edges_widened = json!({
            "solid": true,
            "airtight": true,
            "volume": 970.0,
            "recipe_kind": "fillet",
            "face_types": {"PLANE": 6, "CYLINDER": 12, "SPHERE": 8}
        });
        assert_eq!(
            verify_bevel_receipt(false, Some(&selected), &all_edges_widened),
            Err("modeling_bevel_edges_unverified")
        );
        assert_eq!(
            verify_face_types_match(
                &all_edges_widened,
                &BTreeMap::from([("PLANE".into(), 6), ("CYLINDER".into(), 4)])
            ),
            Err("modeling_bevel_analytic_surface_unverified")
        );

        let mesh_fact = json!({
            "solid": true,
            "airtight": true,
            "volume": 991.0,
            "recipe_kind": "fillet",
            "bevel_edges": [1, 3, 6, 9],
            "face_types": {"MESH": 400}
        });
        assert_eq!(
            verify_bevel_receipt(false, Some(&selected), &mesh_fact),
            Err("modeling_bevel_analytic_surface_unverified")
        );
    }
}
