//! OURS: read-only, bounded, strictly redacted exact recipe lineage summary.
//!
//! Exposes a deterministic provenance tree (known kinds, operation nesting,
//! normalized transform annotations derived from stored `xform` matrices,
//! explicit depth/node truncation and current exactness status).
//!
//! Only allowlisted typed parameters are emitted. Opaque master payloads,
//! serialized document/curve images, arbitrary user text, and unknown keys are
//! never serialized. This summary is explanatory provenance only, never proof
//! of replayability; native geometry_core replay remains the sole authority.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const MAX_DEPTH: usize = 8;
pub const MAX_NODES: usize = 128;

const MATRIX_TOL: f64 = 1e-12;

/// Known native recipe kinds mirrored from `geometry_core::recipe::NATIVE_KINDS`. That crate
/// links OCCT, so it cannot be a dependency here; `known_kinds_match_geometry_core` fails
/// when the two lists drift apart.
pub const KNOWN_KINDS: &[&str] = &[
    "boolean",
    "box",
    "brep_data",
    "cap",
    "chamfer",
    "cone",
    "cylinder",
    "degree",
    "edge_surface",
    "extrude_to_boundary",
    "extrude_to_point",
    "extrusion",
    "face",
    "fillet",
    "infinite_plane",
    "join_exact",
    "local_move",
    "loft",
    "native_master",
    "offset",
    "pipe",
    "planar_face",
    "polyhedron",
    "prism",
    "reverse",
    "revolve",
    "shell",
    "sphere",
    "split_isocurve_piece",
    "split_piece",
    "sweep1",
    "sweep1_freeform_approx",
    "sweep1_parallel",
    "thick_surface",
    "torus",
    "truncated_cone",
    "tube",
];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LineageInput {
    pub object_id: String,
    pub object_found: bool,
    #[serde(default)]
    pub geometry_valid: bool,
    #[serde(default)]
    pub has_exact_master: bool,
    #[serde(default)]
    pub honesty_problem_present: bool,
    #[serde(default)]
    pub recipe: Option<Value>,
}

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "object_id": {
                "type": "string",
                "format": "uuid",
                "minLength": 36,
                "maxLength": 36
            }
        },
        "required": ["object_id"],
        "additionalProperties": false
    })
}

pub fn validate_arguments(args: &Map<String, Value>) -> Result<(), &'static str> {
    if args.len() != 1
        || !args
            .get("object_id")
            .and_then(Value::as_str)
            .is_some_and(crate::catalog::uuid)
    {
        return Err("invalid_recipe_lineage_arguments");
    }
    Ok(())
}

pub fn summarize(input: &LineageInput) -> Result<Value, &'static str> {
    if !crate::catalog::uuid(&input.object_id) {
        return Err("invalid_recipe_lineage_arguments");
    }
    if !input.object_found {
        return Ok(unavailable_response(
            &input.object_id,
            "object_not_found",
            "unavailable",
        ));
    }
    if !input.geometry_valid {
        return Ok(unavailable_response(
            &input.object_id,
            "invalid_geometry",
            "invalid_geometry",
        ));
    }
    let Some(recipe) = input.recipe.as_ref() else {
        let exactness = if input.honesty_problem_present {
            "missing_recipe_honesty_problem"
        } else {
            "missing_recipe"
        };
        return Ok(unavailable_response(
            &input.object_id,
            "recipe_unavailable",
            exactness,
        ));
    };

    let exactness_status = if input.honesty_problem_present {
        "honesty_problem"
    } else if input.has_exact_master {
        "exact_master_present"
    } else {
        "recipe_recorded_without_live_master"
    };

    let mut walker = Walker::default();
    let root = walker.visit(recipe, 0);
    let truncation_reason = match (walker.depth_truncated, walker.node_truncated) {
        (true, true) => Some("max_depth_and_nodes_exceeded"),
        (true, false) => Some("max_depth_exceeded"),
        (false, true) => Some("max_nodes_exceeded"),
        (false, false) => None,
    };
    let truncated = truncation_reason.is_some();
    let status = if truncated {
        "bounded_incomplete"
    } else if walker.contains_unknown_kind {
        "unknown_kind_present"
    } else {
        "complete"
    };

    Ok(json!({
        "object_id": input.object_id,
        "available": true,
        "status": status,
        "exactness_status": exactness_status,
        "has_exact_master": input.has_exact_master,
        "honesty_problem_present": input.honesty_problem_present,
        "explanatory_provenance_only": true,
        "proof_of_replayability": false,
        "geometry_changed": false,
        "limits": {
            "max_depth": MAX_DEPTH,
            "max_nodes": MAX_NODES
        },
        "node_count": walker.node_count,
        "max_depth_observed": walker.max_depth_observed,
        "truncated": truncated,
        "truncation_reason": truncation_reason,
        "contains_unknown_kind": walker.contains_unknown_kind,
        "redacted_key_count": walker.redacted_key_count,
        "lineage": root
    }))
}

fn unavailable_response(object_id: &str, code: &'static str, exactness: &'static str) -> Value {
    json!({
        "object_id": object_id,
        "available": false,
        "status": "unavailable",
        "code": code,
        "exactness_status": exactness,
        "explanatory_provenance_only": true,
        "proof_of_replayability": false,
        "geometry_changed": false,
        "limits": {
            "max_depth": MAX_DEPTH,
            "max_nodes": MAX_NODES
        }
    })
}

#[derive(Default)]
struct Walker {
    node_count: usize,
    max_depth_observed: usize,
    depth_truncated: bool,
    node_truncated: bool,
    contains_unknown_kind: bool,
    redacted_key_count: usize,
}

impl Walker {
    fn visit(&mut self, value: &Value, depth: usize) -> Value {
        if depth > MAX_DEPTH {
            self.depth_truncated = true;
            return json!({
                "kind": "truncated",
                "truncated": true,
                "reason": "max_depth_exceeded",
                "depth": depth
            });
        }
        if self.node_count >= MAX_NODES {
            self.node_truncated = true;
            return json!({
                "kind": "truncated",
                "truncated": true,
                "reason": "max_nodes_exceeded",
                "depth": depth
            });
        }
        self.node_count += 1;
        if depth > self.max_depth_observed {
            self.max_depth_observed = depth;
        }

        let Some(recipe) = value.as_object() else {
            self.contains_unknown_kind = true;
            return json!({
                "kind": "unknown",
                "known_kind": false,
                "refused": true,
                "reason": "invalid_recipe_node",
                "children": []
            });
        };

        let raw_kind = recipe.get("kind").and_then(Value::as_str);
        let known_kind =
            raw_kind.and_then(|k| KNOWN_KINDS.iter().copied().find(|known| *known == k));
        let transform = recipe.get("xform").and_then(normalize_xform);

        let Some(kind) = known_kind else {
            self.contains_unknown_kind = true;
            // Count non-reserved keys as redacted without ever echoing unknown key names or values.
            let extra = recipe
                .keys()
                .filter(|k| k.as_str() != "kind" && k.as_str() != "xform")
                .count();
            self.redacted_key_count += extra;
            let mut node = Map::new();
            node.insert("kind".into(), json!("unknown"));
            node.insert("known_kind".into(), json!(false));
            node.insert("refused".into(), json!(true));
            node.insert("reason".into(), json!("unknown_recipe_kind"));
            if let Some(xf) = transform {
                node.insert("transform".into(), xf);
            }
            if extra > 0 {
                node.insert("redacted_key_count".into(), json!(extra));
            }
            node.insert("children".into(), json!([]));
            return Value::Object(node);
        };

        let (parameters, node_redacted, opaque_redacted) = extract_safe_parameters(kind, recipe);
        self.redacted_key_count += node_redacted;

        let mut node = Map::new();
        node.insert("kind".into(), json!(kind));
        node.insert("known_kind".into(), json!(true));

        if kind == "boolean" {
            let op = match recipe.get("op").and_then(Value::as_str) {
                Some("UNION") => "union",
                Some("DIFFERENCE") => "difference",
                Some("INTERSECTION") => "intersection",
                _ => "unknown",
            };
            node.insert("operation".into(), json!(op));
        }

        if let Some(xf) = transform {
            node.insert("transform".into(), xf);
        }
        if opaque_redacted {
            node.insert("opaque_payload_redacted".into(), json!(true));
        }
        if node_redacted > 0 {
            node.insert("redacted_key_count".into(), json!(node_redacted));
        }
        node.insert("parameters".into(), Value::Object(parameters));

        let children = self.visit_children(kind, recipe, depth);
        node.insert("children".into(), Value::Array(children));
        Value::Object(node)
    }

    fn visit_children(
        &mut self,
        kind: &str,
        recipe: &Map<String, Value>,
        depth: usize,
    ) -> Vec<Value> {
        let mut out = Vec::new();
        match kind {
            "boolean" => {
                for (role, key) in [("left", "a"), ("right", "b")] {
                    if let Some(child) = recipe.get(key) {
                        let summary = self.visit(child, depth + 1);
                        out.push(json!({"role": role, "node": summary}));
                    }
                }
            }
            "cap"
            | "degree"
            | "reverse"
            | "chamfer"
            | "face"
            | "fillet"
            | "infinite_plane"
            | "local_move"
            | "prism"
            | "shell"
            | "split_isocurve_piece"
            | "split_piece"
            | "thick_surface" => {
                if let Some(child) = recipe.get("a") {
                    let summary = self.visit(child, depth + 1);
                    out.push(json!({"role": "operand", "node": summary}));
                }
            }
            "extrude_to_boundary" => {
                for (role, key) in [("source", "source"), ("boundary", "boundary")] {
                    if let Some(child) = recipe.get(key)
                        && child.as_object().is_some_and(|m| m.contains_key("kind"))
                    {
                        let summary = self.visit(child, depth + 1);
                        out.push(json!({"role": role, "node": summary}));
                    }
                }
            }
            "join_exact" => {
                if let Some(operands) = recipe.get("operands").and_then(Value::as_array) {
                    for (index, operand) in operands.iter().enumerate() {
                        if depth + 1 > MAX_DEPTH {
                            self.depth_truncated = true;
                            out.push(json!({
                                "role": "operand",
                                "index": index,
                                "node": {
                                    "kind": "truncated",
                                    "truncated": true,
                                    "reason": "max_depth_exceeded",
                                    "depth": depth + 1
                                }
                            }));
                            break;
                        }
                        if self.node_count >= MAX_NODES {
                            self.node_truncated = true;
                            out.push(json!({
                                "role": "operand",
                                "index": index,
                                "node": {
                                    "kind": "truncated",
                                    "truncated": true,
                                    "reason": "max_nodes_exceeded",
                                    "depth": depth + 1
                                }
                            }));
                            break;
                        }
                        let summary = self.visit(operand, depth + 1);
                        out.push(json!({"role": "operand", "index": index, "node": summary}));
                    }
                }
            }
            _ => {}
        }
        out
    }
}

fn norm_zero(v: f64) -> f64 {
    if v.abs() <= MATRIX_TOL { 0.0 } else { v }
}

fn finite_number(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite()).map(norm_zero)
}

fn finite_vec3(v: &Value) -> Option<[f64; 3]> {
    let arr = v.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    Some([
        finite_number(arr.first()?)?,
        finite_number(arr.get(1)?)?,
        finite_number(arr.get(2)?)?,
    ])
}

fn flag_bool(v: &Value) -> Option<bool> {
    if let Some(b) = v.as_bool() {
        Some(b)
    } else {
        v.as_f64().filter(|n| n.is_finite()).map(|n| n != 0.0)
    }
}

fn allowed_enum<'a>(v: &Value, allowed: &[&'a str]) -> Option<&'a str> {
    let raw = v.as_str()?;
    allowed
        .iter()
        .copied()
        .find(|candidate| candidate.eq_ignore_ascii_case(raw))
}

/// Normalize a persisted 4x4 row-major `xform` array into a typed transform annotation.
/// Returns `None` for null, empty, or exact identity matrices.
fn normalize_xform(value: &Value) -> Option<Value> {
    match value {
        Value::Null => return None,
        Value::Array(arr) if arr.is_empty() => return None,
        _ => {}
    }
    let Some(arr) = value.as_array() else {
        return Some(invalid_xform_annotation());
    };
    if arr.len() != 16 {
        return Some(invalid_xform_annotation());
    }
    let mut m = [0.0_f64; 16];
    for (idx, item) in arr.iter().enumerate() {
        let Some(n) = item.as_f64().filter(|n| n.is_finite()) else {
            return Some(invalid_xform_annotation());
        };
        if let Some(slot) = m.get_mut(idx) {
            *slot = n;
        }
    }

    // Bottom row must be [0, 0, 0, 1] for an affine solid transform.
    let affine_bottom = m[12].abs() <= MATRIX_TOL
        && m[13].abs() <= MATRIX_TOL
        && m[14].abs() <= MATRIX_TOL
        && (m[15] - 1.0).abs() <= MATRIX_TOL;
    if !affine_bottom {
        return Some(invalid_xform_annotation());
    }

    let tx = norm_zero(m[3]);
    let ty = norm_zero(m[7]);
    let tz = norm_zero(m[11]);
    let has_translation = tx != 0.0 || ty != 0.0 || tz != 0.0;

    let linear_is_identity = (m[0] - 1.0).abs() <= MATRIX_TOL
        && m[1].abs() <= MATRIX_TOL
        && m[2].abs() <= MATRIX_TOL
        && m[4].abs() <= MATRIX_TOL
        && (m[5] - 1.0).abs() <= MATRIX_TOL
        && m[6].abs() <= MATRIX_TOL
        && m[8].abs() <= MATRIX_TOL
        && m[9].abs() <= MATRIX_TOL
        && (m[10] - 1.0).abs() <= MATRIX_TOL;

    if linear_is_identity && !has_translation {
        return None;
    }

    let det = m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
        + m[2] * (m[4] * m[9] - m[5] * m[8]);

    let c0 = [m[0], m[4], m[8]];
    let c1 = [m[1], m[5], m[9]];
    let c2 = [m[2], m[6], m[10]];
    let dot = |u: [f64; 3], v: [f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let s0 = dot(c0, c0).sqrt();
    let s1 = dot(c1, c1).sqrt();
    let s2 = dot(c2, c2).sqrt();
    let orthogonal = dot(c0, c1).abs() <= MATRIX_TOL * (s0 * s1).max(1.0)
        && dot(c0, c2).abs() <= MATRIX_TOL * (s0 * s2).max(1.0)
        && dot(c1, c2).abs() <= MATRIX_TOL * (s1 * s2).max(1.0);
    let uniform_scale = orthogonal
        && (s0 - s1).abs() <= MATRIX_TOL * s0.max(1.0)
        && (s0 - s2).abs() <= MATRIX_TOL * s0.max(1.0);

    let classification = if det.abs() <= MATRIX_TOL {
        "singular"
    } else if linear_is_identity {
        "translation"
    } else if uniform_scale && det < 0.0 {
        "reflection"
    } else if uniform_scale && (s0 - 1.0).abs() <= MATRIX_TOL {
        "rigid"
    } else if uniform_scale {
        "similarity"
    } else {
        "affine"
    };

    let mut out = Map::new();
    out.insert("derived_from".into(), json!("node_xform"));
    out.insert("synthetic_recipe_node".into(), json!(false));
    out.insert("classification".into(), json!(classification));
    out.insert("has_translation".into(), json!(has_translation));
    out.insert("translation".into(), json!([tx, ty, tz]));
    out.insert("has_rotation_or_scale".into(), json!(!linear_is_identity));
    if uniform_scale && det.abs() > MATRIX_TOL {
        out.insert("uniform_scale".into(), json!(norm_zero(s0)));
    }
    out.insert("determinant".into(), json!(norm_zero(det)));
    Some(Value::Object(out))
}

fn invalid_xform_annotation() -> Value {
    json!({
        "derived_from": "node_xform",
        "synthetic_recipe_node": false,
        "classification": "invalid_xform"
    })
}

/// Strictly allowlisted parameter extraction. Returns `(safe_parameters, redacted_key_count, opaque_payload_redacted)`.
/// Never copies unknown key names, unknown key values, opaque binary payloads, or arbitrary strings.
fn extract_safe_parameters(
    kind: &str,
    recipe: &Map<String, Value>,
) -> (Map<String, Value>, usize, bool) {
    let mut params = Map::new();
    let mut redacted = 0usize;
    let mut opaque_redacted = false;

    for (key, value) in recipe {
        let key_str = key.as_str();
        if matches!(key_str, "kind" | "xform") {
            continue;
        }
        let handled = match (kind, key_str) {
            ("boolean", "op" | "a" | "b") => true,
            ("degree" | "reverse", "a") => true,
            ("degree", "degree") => {
                if let Some(degree) = value.as_u64().filter(|d| (1..=25).contains(d)) {
                    params.insert("degree".into(), json!(degree));
                }
                true
            }
            ("boolean", "merge_coplanar") => {
                if let Some(b) = value.as_bool() {
                    params.insert("merge_coplanar".into(), json!(b));
                }
                true
            }
            ("box", "dx" | "dy" | "dz")
            | ("cylinder" | "cone", "radius" | "height")
            | ("truncated_cone", "radius" | "top" | "height")
            | ("sphere", "radius")
            | ("torus", "major" | "minor")
            | ("tube", "outer" | "inner" | "height")
            | ("pipe", "radius" | "end_radius" | "inner_radius" | "inner_end_radius")
            | ("revolve", "angle")
            | ("fillet" | "chamfer", "size")
            | ("shell", "thickness")
            | ("thick_surface", "distance")
            | (
                "cap" | "join_exact" | "brep_data" | "sweep1_freeform_approx" | "sweep1_parallel",
                "tolerance",
            )
            | ("face" | "local_move", "index") => {
                if let Some(n) = finite_number(value) {
                    params.insert(key.clone(), json!(n));
                }
                true
            }
            ("cap" | "join_exact" | "sweep1_freeform_approx" | "sweep1_parallel", "version") => {
                if let Some(v) = value.as_i64() {
                    params.insert("version".into(), json!(v));
                }
                true
            }
            ("extrusion" | "extrude_to_boundary" | "prism", "dir")
            | ("revolve", "origin" | "axis")
            | ("sweep1", "binormal")
            | ("sweep1_parallel", "axis" | "across")
            | ("local_move", "vector") => {
                if let Some(vec3) = finite_vec3(value) {
                    params.insert(key.clone(), json!(vec3));
                }
                true
            }
            ("extrusion" | "extrude_to_boundary" | "prism", "both" | "solid")
            | ("extrusion", "flip")
            | ("extrude_to_boundary" | "prism", "split_at_tangents")
            | ("fillet" | "chamfer", "trim_and_join")
            | ("polyhedron", "open") => {
                if let Some(b) = flag_bool(value) {
                    params.insert(key.clone(), json!(b));
                }
                true
            }
            ("extrusion" | "extrude_to_boundary", "draft") => {
                if let Some(n) = finite_number(value) {
                    params.insert("draft".into(), json!(n));
                } else if let Some(b) = value.as_bool() {
                    params.insert("draft".into(), json!(b));
                }
                true
            }
            ("planar_face" | "split_piece" | "split_isocurve_piece", "shrink") => {
                if let Some(b) = value.as_bool() {
                    params.insert("shrink".into(), json!(b));
                }
                true
            }
            ("extrusion", "corners") => {
                if let Some(e) = allowed_enum(value, &["sharp", "round", "miter"]) {
                    params.insert("corners".into(), json!(e));
                }
                true
            }
            ("pipe", "blend") => {
                if let Some(e) = allowed_enum(value, &["local", "global", "linear"]) {
                    params.insert("blend".into(), json!(e));
                }
                true
            }
            ("pipe", "cap") => {
                if let Some(e) = allowed_enum(value, &["none", "flat", "round"]) {
                    params.insert("cap".into(), json!(e));
                }
                true
            }
            ("local_move", "component") => {
                if let Some(e) = allowed_enum(value, &["face", "edge", "vertex"]) {
                    params.insert("component".into(), json!(e));
                }
                true
            }
            ("native_master", "wrapper_type") => {
                if let Some(e) = allowed_enum(value, &["Brep", "Extrusion"]) {
                    params.insert("wrapper_type".into(), json!(e));
                }
                true
            }
            // Structural counts for list-valued geometry inputs without leaking raw coordinates/strings.
            ("edge_surface" | "split_piece", "curves") => {
                if let Some(arr) = value.as_array() {
                    params.insert("curve_count".into(), json!(arr.len()));
                }
                true
            }
            ("planar_face", "loops") => {
                if let Some(arr) = value.as_array() {
                    params.insert("loop_count".into(), json!(arr.len()));
                }
                true
            }
            ("polyhedron", "vertices") => {
                if let Some(arr) = value.as_array() {
                    params.insert("vertex_count".into(), json!(arr.len()));
                }
                true
            }
            ("polyhedron", "faces") => {
                if let Some(arr) = value.as_array() {
                    params.insert("face_count".into(), json!(arr.len()));
                }
                true
            }
            ("shell", "remove") => {
                if let Some(arr) = value.as_array() {
                    params.insert("removed_face_count".into(), json!(arr.len()));
                }
                true
            }
            ("fillet" | "chamfer", "edges") => {
                if let Some(arr) = value.as_array() {
                    params.insert("edge_count".into(), json!(arr.len()));
                }
                true
            }
            ("fillet" | "chamfer", "edge_targets" | "edge_radii" | "edge_endpoints") => true,
            ("join_exact", "operands") => {
                if let Some(arr) = value.as_array() {
                    params.insert("operand_count".into(), json!(arr.len()));
                }
                true
            }
            ("sweep1_freeform_approx" | "sweep1_parallel", "sections") => {
                if let Some(arr) = value.as_array() {
                    params.insert("section_count".into(), json!(arr.len()));
                }
                true
            }
            ("sweep1_freeform_approx" | "sweep1_parallel", "parameters" | "reverse") => true,
            ("split_isocurve_piece", "u_params") => {
                if let Some(arr) = value.as_array() {
                    params.insert("u_param_count".into(), json!(arr.len()));
                }
                true
            }
            ("split_isocurve_piece", "v_params") => {
                if let Some(arr) = value.as_array() {
                    params.insert("v_param_count".into(), json!(arr.len()));
                }
                true
            }
            // Known child-recipe keys handled by visit_children.
            (
                "cap"
                | "chamfer"
                | "face"
                | "fillet"
                | "infinite_plane"
                | "local_move"
                | "prism"
                | "shell"
                | "split_isocurve_piece"
                | "split_piece"
                | "thick_surface",
                "a",
            ) => true,
            ("extrude_to_boundary", "source" | "boundary" | "source_kind") => true,
            // Known opaque/serialized geometry or provenance keys: explicitly redacted, never echoed.
            ("native_master", "data" | "encoding")
            | ("brep_data", "data")
            | ("cap", "source" | "result")
            | ("join_exact", "result")
            | ("local_move", "target")
            | ("extrusion" | "revolve", "profile")
            | ("pipe" | "sweep1" | "sweep1_freeform_approx" | "sweep1_parallel", "rail")
            | ("sweep1", "section")
            | ("sweep1_freeform_approx", "source_provenance")
            | ("split_piece" | "split_isocurve_piece", "signature") => {
                opaque_redacted = true;
                true
            }
            _ => false,
        };
        if !handled {
            redacted += 1;
        }
    }

    (params, redacted, opaque_redacted)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "123e4567-e89b-12d3-a456-426614174000";

    #[test]
    fn known_kinds_match_geometry_core() {
        let source = include_str!("../../geometry_core/src/recipe.rs");
        let start = source
            .find("pub const NATIVE_KINDS: &[&str] = &[")
            .expect("geometry_core NATIVE_KINDS");
        let body = &source[start..];
        let body = &body[body.find("= &[").unwrap() + 4..body.find("];").unwrap()];
        let native: Vec<&str> = body
            .split(',')
            .map(|k| k.trim().trim_matches('"'))
            .filter(|k| !k.is_empty())
            .collect();
        assert!(native.len() > 30, "{native:?}");
        assert_eq!(
            KNOWN_KINDS,
            native.as_slice(),
            "KNOWN_KINDS drifted from NATIVE_KINDS"
        );
    }

    #[test]
    fn argument_validation_enforces_strict_uuid_only() {
        assert!(validate_arguments(json!({"object_id": ID}).as_object().unwrap()).is_ok());
        for bad in [
            json!({}),
            json!({"object_id": "not-a-uuid"}),
            json!({"object_id": ID, "extra": true}),
            json!({"object_id": 42}),
        ] {
            assert_eq!(
                validate_arguments(bad.as_object().unwrap()),
                Err("invalid_recipe_lineage_arguments")
            );
        }
    }

    #[test]
    fn identity_xform_is_omitted_and_translation_is_normalized() {
        let id_xf = json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
        assert!(normalize_xform(&id_xf).is_none());

        let tr_xf = json!([1, 0, 0, 12.5, 0, 1, 0, -4.0, 0, 0, 1, 0, 0, 0, 0, 1]);
        let norm = normalize_xform(&tr_xf).unwrap();
        assert_eq!(norm["derived_from"], "node_xform");
        assert_eq!(norm["synthetic_recipe_node"], false);
        assert_eq!(norm["classification"], "translation");
        assert_eq!(norm["translation"], json!([12.5, -4.0, 0.0]));
    }
}
