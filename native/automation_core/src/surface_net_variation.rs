//! OURS: bounded untrimmed NURBS surface control-net variation draft tool.
//!
//! Authors a reviewable `Action::NurbsSurface` draft from an explicit `<= 8x8`
//! bicubic-compatible untrimmed homogeneous control net, bounded Cartesian
//! deltas, and a `preserve_boundary` flag. Never mutates document state, never
//! alters mesh vertices, and never claims unmeasured G2 continuity,
//! airtightness, or automatic aesthetic improvement. Separate normal
//! `narwhal_model` review/build remains required for publication.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub const MAX_DEGREE: usize = 3;
pub const MAX_POINTS_PER_AXIS: usize = 8;
pub const MAX_DELTAS: usize = MAX_POINTS_PER_AXIS * MAX_POINTS_PER_AXIS;
pub const MAX_COORD: f64 = 1e6;
pub const MAX_DELTA_COMPONENT: f64 = 1e4;
pub const MAX_DELTA_NORM: f64 = 1e4;
pub const MIN_WEIGHT: f64 = 1e-9;
pub const MAX_WEIGHT: f64 = 1e6;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ControlPointDelta {
    pub u: usize,
    pub v: usize,
    pub delta: [f64; 3],
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VariationRequest {
    pub degree_u: usize,
    pub degree_v: usize,
    pub points: Vec<Vec<[f64; 4]>>,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    pub deltas: Vec<ControlPointDelta>,
    pub preserve_boundary: bool,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub replace: Option<String>,
}

fn bounded_coord(v: f64) -> bool {
    v.is_finite() && v.abs() <= MAX_COORD
}

fn homogeneous_point_valid(p: &[f64; 4]) -> bool {
    let w = p[3];
    p.iter().all(|x| bounded_coord(*x))
        && (MIN_WEIGHT..=MAX_WEIGHT).contains(&w)
        && p[..3].iter().all(|x| bounded_coord(x / w))
}

fn knots_valid(degree: usize, count: usize, knots: &[f64]) -> bool {
    if knots.len() != count + degree + 1
        || !knots.iter().all(|k| bounded_coord(*k))
        || !knots.windows(2).all(|w| w[0] <= w[1])
    {
        return false;
    }
    let Some(&domain_start) = knots.get(degree) else {
        return false;
    };
    let Some(&domain_end) = knots.get(count) else {
        return false;
    };
    if domain_start >= domain_end {
        return false;
    }
    knots
        .iter()
        .enumerate()
        .all(|(i, k)| i < degree + 1 || knots.get(i - degree - 1).is_some_and(|prev| *k != *prev))
}

fn is_boundary_index(u: usize, v: usize, nu: usize, nv: usize) -> bool {
    u == 0 || u + 1 == nu || v == 0 || v + 1 == nv
}

fn apply_rational_delta(point: [f64; 4], delta: [f64; 3]) -> Result<[f64; 4], &'static str> {
    let w = point[3];
    if !bounded_coord(w) || !(MIN_WEIGHT..=MAX_WEIGHT).contains(&w) {
        return Err("invalid_control_point_weight");
    }
    // Homogeneous coordinates store [x*w, y*w, z*w, w], so a Cartesian shift
    // `delta` scales by `w` while preserving the weight exactly.
    let updated = [
        point[0] + w * delta[0],
        point[1] + w * delta[1],
        point[2] + w * delta[2],
        w,
    ];
    if !homogeneous_point_valid(&updated) {
        return Err("coordinate_out_of_bounds");
    }
    Ok(updated)
}

fn check_forbidden_keys(args: &Map<String, Value>) -> Result<(), &'static str> {
    for key in args.keys() {
        match key.as_str() {
            "trimmed" | "trim_curves" | "trim_loops" | "trims" => {
                return Err("trimmed_surface_unsupported");
            }
            "faces" | "face_count" | "multiface" | "brep_faces" => {
                return Err("multiface_surface_unsupported");
            }
            "mesh" | "mesh_vertices" | "vertices" => {
                return Err("mesh_vertex_editing_unsupported");
            }
            "g2" | "continuity" | "airtight" | "watertight" | "aesthetic" | "claims" => {
                return Err("unmeasured_quality_claim_refused");
            }
            _ => {}
        }
    }
    Ok(())
}

impl VariationRequest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(1..=MAX_DEGREE).contains(&self.degree_u) || !(1..=MAX_DEGREE).contains(&self.degree_v)
        {
            return Err("invalid_surface_net_degree");
        }
        let nu = self.points.len();
        let nv = self.points.first().map_or(0, Vec::len);
        if nu == 0 || nv == 0 {
            return Err("invalid_surface_net_dimensions");
        }
        if nu > MAX_POINTS_PER_AXIS || nv > MAX_POINTS_PER_AXIS {
            return Err("control_net_too_large");
        }
        if self.points.iter().any(|row| row.len() != nv) {
            return Err("non_rectangular_control_net");
        }
        if nu <= self.degree_u || nv <= self.degree_v {
            return Err("insufficient_control_points");
        }
        if !knots_valid(self.degree_u, nu, &self.knots_u)
            || !knots_valid(self.degree_v, nv, &self.knots_v)
        {
            return Err("invalid_knot_vector");
        }
        if !self
            .points
            .iter()
            .all(|row| row.iter().all(homogeneous_point_valid))
        {
            return Err("invalid_control_point");
        }
        if self.deltas.is_empty() {
            return Err("empty_control_point_deltas");
        }
        if self.deltas.len() > MAX_DELTAS {
            return Err("too_many_control_point_deltas");
        }
        if let Some(label) = self.label.as_deref()
            && (label.trim().is_empty() || label.len() > 128 || label.chars().any(char::is_control))
        {
            return Err("invalid_surface_net_arguments");
        }
        if let Some(name) = self.name.as_deref()
            && (name.trim().is_empty() || name.len() > 96 || name.chars().any(char::is_control))
        {
            return Err("invalid_surface_net_arguments");
        }
        if let Some(replace) = self.replace.as_deref()
            && !crate::catalog::uuid(replace)
        {
            return Err("invalid_surface_net_arguments");
        }
        let mut seen = HashSet::new();
        for item in &self.deltas {
            if item.u >= nu || item.v >= nv {
                return Err("delta_index_out_of_range");
            }
            if !seen.insert((item.u, item.v)) {
                return Err("duplicate_control_point_delta");
            }
            if self.preserve_boundary && is_boundary_index(item.u, item.v, nu, nv) {
                return Err("boundary_edit_forbidden");
            }
            if !item
                .delta
                .iter()
                .all(|c| c.is_finite() && c.abs() <= MAX_DELTA_COMPONENT)
            {
                return Err("delta_out_of_bounds");
            }
            let norm = (item.delta[0] * item.delta[0]
                + item.delta[1] * item.delta[1]
                + item.delta[2] * item.delta[2])
                .sqrt();
            if !norm.is_finite() || norm > MAX_DELTA_NORM {
                return Err("delta_out_of_bounds");
            }
        }
        Ok(())
    }
}

pub fn parse_and_validate(args: &Map<String, Value>) -> Result<VariationRequest, &'static str> {
    check_forbidden_keys(args)?;
    let request: VariationRequest = serde_json::from_value(Value::Object(args.clone()))
        .map_err(|_| "invalid_surface_net_arguments")?;
    request.validate()?;
    Ok(request)
}

pub fn validate(args: &Map<String, Value>) -> Result<(), &'static str> {
    let request = parse_and_validate(args)?;
    let _ = author_draft(&request)?;
    Ok(())
}

pub fn author_draft(request: &VariationRequest) -> Result<Value, &'static str> {
    request.validate()?;
    let nu = request.points.len();
    let nv = request.points.first().map_or(0, Vec::len);
    let mut updated_points = request.points.clone();
    let mut boundary_preserved = true;
    let mut edited_indices = Vec::with_capacity(request.deltas.len());

    for item in &request.deltas {
        if is_boundary_index(item.u, item.v, nu, nv) {
            boundary_preserved = false;
        }
        let slot = updated_points
            .get_mut(item.u)
            .and_then(|row| row.get_mut(item.v))
            .ok_or("delta_index_out_of_range")?;
        *slot = apply_rational_delta(*slot, item.delta)?;
        edited_indices.push([item.u, item.v]);
    }

    let action = crate::modeling::Action::NurbsSurface {
        degree_u: request.degree_u,
        degree_v: request.degree_v,
        points: updated_points,
        knots_u: request.knots_u.clone(),
        knots_v: request.knots_v.clone(),
    };
    let label = request
        .label
        .as_deref()
        .unwrap_or("Surface control-net variation draft")
        .to_owned();
    let name = request
        .name
        .as_deref()
        .unwrap_or("Surface variation draft")
        .to_owned();
    let batch = crate::modeling::Batch {
        label,
        steps: vec![crate::modeling::Step {
            id: "surface_variation".into(),
            name,
            publish: true,
            replace: request.replace.clone(),
            action: action.clone(),
        }],
    };
    batch.validate(0.0)?;

    Ok(json!({
        "status": "surface_net_variation_draft",
        "applied": false,
        "draft_only": true,
        "requires_modeling_review": true,
        "authority_carried": false,
        "surface_topology": "single_untrimmed_nurbs_surface",
        "mesh_vertices_altered": false,
        "preserve_boundary": request.preserve_boundary,
        "boundary_preserved": boundary_preserved,
        "knots_preserved": true,
        "weights_preserved": true,
        "count_u": nu,
        "count_v": nv,
        "edited_indices": edited_indices,
        "unmeasured_claims": {
            "g2_continuity_verified": false,
            "airtight_verified": false,
            "aesthetic_improvement_claimed": false
        },
        "action": action,
        "batch_draft": batch
    }))
}

pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "degree_u": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_DEGREE
            },
            "degree_v": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_DEGREE
            },
            "points": {
                "type": "array",
                "minItems": 2,
                "maxItems": MAX_POINTS_PER_AXIS,
                "description": "Rectangular U rows of V homogeneous control points [x*w,y*w,z*w,w], <=8x8, positive weights.",
                "items": {
                    "type": "array",
                    "minItems": 2,
                    "maxItems": MAX_POINTS_PER_AXIS,
                    "items": {
                        "type": "array",
                        "minItems": 4,
                        "maxItems": 4,
                        "items": {"type": "number", "minimum": -MAX_COORD, "maximum": MAX_COORD}
                    }
                }
            },
            "knots_u": {
                "type": "array",
                "minItems": 4,
                "maxItems": MAX_POINTS_PER_AXIS + MAX_DEGREE + 1,
                "items": {"type": "number", "minimum": -MAX_COORD, "maximum": MAX_COORD},
                "description": "Full nondecreasing knot vector (count_u+degree_u+1 entries), preserved unchanged."
            },
            "knots_v": {
                "type": "array",
                "minItems": 4,
                "maxItems": MAX_POINTS_PER_AXIS + MAX_DEGREE + 1,
                "items": {"type": "number", "minimum": -MAX_COORD, "maximum": MAX_COORD},
                "description": "Full nondecreasing knot vector (count_v+degree_v+1 entries), preserved unchanged."
            },
            "deltas": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_DELTAS,
                "description": "Bounded unique (u,v) Cartesian deltas applied as w*delta to homogeneous xyz*w.",
                "items": {
                    "type": "object",
                    "properties": {
                        "u": {"type": "integer", "minimum": 0, "maximum": MAX_POINTS_PER_AXIS - 1},
                        "v": {"type": "integer", "minimum": 0, "maximum": MAX_POINTS_PER_AXIS - 1},
                        "delta": {
                            "type": "array",
                            "minItems": 3,
                            "maxItems": 3,
                            "items": {"type": "number", "minimum": -MAX_DELTA_COMPONENT, "maximum": MAX_DELTA_COMPONENT}
                        }
                    },
                    "required": ["u", "v", "delta"],
                    "additionalProperties": false
                }
            },
            "preserve_boundary": {
                "type": "boolean",
                "description": "When true, boundary control points (u=0, u=nu-1, v=0, v=nv-1) cannot be edited."
            },
            "label": {
                "type": ["string", "null"],
                "minLength": 1,
                "maxLength": 128
            },
            "name": {
                "type": ["string", "null"],
                "minLength": 1,
                "maxLength": 96
            },
            "replace": {
                "type": ["string", "null"],
                "format": "uuid",
                "minLength": 36,
                "maxLength": 36
            }
        },
        "required": [
            "degree_u",
            "degree_v",
            "points",
            "knots_u",
            "knots_v",
            "deltas",
            "preserve_boundary"
        ],
        "additionalProperties": false
    })
}

pub fn definition() -> crate::provider::ToolDefinition {
    crate::provider::ToolDefinition {
        name: "narwhal_surface_net_variation".into(),
        description: "OURS: Author a reviewable untrimmed NURBS surface control-net variation draft (<=8x8, degree 1-3) from explicit homogeneous control points [x*w,y*w,z*w,w], full knot vectors, bounded Cartesian deltas, and preserve_boundary. Draft-only: never modifies the document, alters mesh vertices, or claims G2 continuity, airtightness, or automatic aesthetic improvement. Separate normal narwhal_model review/build is required to publish.".into(),
        parameters: schema(),
    }
}
