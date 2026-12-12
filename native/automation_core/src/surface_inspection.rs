//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Bounded argument validation, domain mapping, unit-tangent normalization, and
//! canonical result assembly for single untrimmed exact surface parameter sampling
//! (`narwhal_surface_samples` / `narwhal.surface_samples`, Issue #637).
//!
//! OURS: New workflow inspection policy. Inputs are at most 32 explicit normalized
//! `(u, v)` fractions in `[0, 1]^2`; Rust maps them to raw surface-domain parameters
//! using the explicit `[u0, u1]` and `[v0, v1]` domains. Raw partial derivatives
//! `dP/du` and `dP/dv` are evaluated natively by `narwhal_pure_core_surface_samples_v1`;
//! this module never evaluates surfaces by finite difference or mesh substitution.

use serde_json::{Map, Value, json};

pub const MAX_PAIRS: usize = 32;
const SINGULAR_SIN_TOL: f64 = 1.490_116_119_385e-8;
const NORMAL_AGREEMENT_TOL: f64 = 1e-6;

fn uuid_schema() -> Value {
    json!({"type":"string","format":"uuid","minLength":36,"maxLength":36})
}

fn fraction_schema() -> Value {
    json!({"type":"number","minimum":0,"maximum":1})
}

pub fn samples_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "object_id": uuid_schema(),
            "uv_pairs": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_PAIRS,
                "items": {
                    "type": "array",
                    "minItems": 2,
                    "maxItems": 2,
                    "items": fraction_schema()
                }
            }
        },
        "required": ["object_id", "uv_pairs"],
        "additionalProperties": false
    })
}

fn parse_uv_pairs(args: &Map<String, Value>) -> Result<Vec<[f64; 2]>, &'static str> {
    if args.len() != 2 {
        return Err("invalid_surface_sample_arguments");
    }
    let id_ok = args
        .get("object_id")
        .and_then(Value::as_str)
        .is_some_and(crate::catalog::uuid);
    if !id_ok {
        return Err("invalid_surface_sample_arguments");
    }
    let Some(items) = args.get("uv_pairs").and_then(Value::as_array) else {
        return Err("invalid_surface_sample_arguments");
    };
    if items.is_empty() || items.len() > MAX_PAIRS {
        return Err("invalid_surface_sample_arguments");
    }
    let mut pairs = Vec::with_capacity(items.len());
    for item in items {
        let Some(pair) = item.as_array() else {
            return Err("invalid_surface_sample_arguments");
        };
        if pair.len() != 2 {
            return Err("invalid_surface_sample_arguments");
        }
        let Some(fu) = pair.first().and_then(Value::as_f64) else {
            return Err("invalid_surface_sample_arguments");
        };
        let Some(fv) = pair.get(1).and_then(Value::as_f64) else {
            return Err("invalid_surface_sample_arguments");
        };
        if !fu.is_finite()
            || !fv.is_finite()
            || !(0.0..=1.0).contains(&fu)
            || !(0.0..=1.0).contains(&fv)
        {
            return Err("invalid_surface_sample_arguments");
        }
        pairs.push([fu, fv]);
    }
    Ok(pairs)
}

pub fn validate_samples(args: &Map<String, Value>) -> Result<(), &'static str> {
    parse_uv_pairs(args).map(|_| ())
}

fn valid_domain(domain: [f64; 2]) -> bool {
    domain[0].is_finite() && domain[1].is_finite() && domain[0] < domain[1]
}

fn map_fraction(domain: [f64; 2], fraction: f64) -> Result<f64, &'static str> {
    if !fraction.is_finite() || !(0.0..=1.0).contains(&fraction) {
        return Err("invalid_surface_sample_arguments");
    }
    let raw = if fraction == 0.0 {
        domain[0]
    } else if fraction == 1.0 {
        domain[1]
    } else {
        domain[0] + (domain[1] - domain[0]) * fraction
    };
    if !raw.is_finite() || raw < domain[0] || raw > domain[1] {
        return Err("invalid_surface_domain");
    }
    Ok(raw)
}

/// Validate provider arguments and map normalized `(u, v)` fractions to flat raw
/// surface-domain `[u0, v0, u1, v1, ...]` parameters for `narwhal_pure_core_surface_samples_v1`.
pub fn plan_raw_uvs(
    args: &Map<String, Value>,
    domain_u: [f64; 2],
    domain_v: [f64; 2],
) -> Result<Value, &'static str> {
    let pairs = parse_uv_pairs(args)?;
    if !valid_domain(domain_u) || !valid_domain(domain_v) {
        return Err("invalid_surface_domain");
    }
    let object_id = args
        .get("object_id")
        .and_then(Value::as_str)
        .ok_or("invalid_surface_sample_arguments")?;
    let mut raw_uvs = Vec::with_capacity(pairs.len() * 2);
    for &[fu, fv] in &pairs {
        raw_uvs.push(map_fraction(domain_u, fu)?);
        raw_uvs.push(map_fraction(domain_v, fv)?);
    }
    Ok(json!({
        "status": "surface_sample_plan",
        "object_id": object_id,
        "domain_u": domain_u,
        "domain_v": domain_v,
        "normalized_uvs": pairs,
        "raw_uvs": raw_uvs
    }))
}

fn vec3_norm(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn vec3_unitize(v: [f64; 3]) -> Option<[f64; 3]> {
    if !v.iter().all(|x| x.is_finite()) {
        return None;
    }
    let len = vec3_norm(v);
    if !len.is_finite() || len == 0.0 {
        return None;
    }
    let inv = 1.0 / len;
    let out = [v[0] * inv, v[1] * inv, v[2] * inv];
    out.iter().all(|x| x.is_finite()).then_some(out)
}

fn vec3_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn vec3_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn slice_vec3(chunk: &[f64], start: usize) -> Option<[f64; 3]> {
    let x = *chunk.get(start)?;
    let y = *chunk.get(start + 1)?;
    let z = *chunk.get(start + 2)?;
    (x.is_finite() && y.is_finite() && z.is_finite()).then_some([x, y, z])
}

/// Assemble the canonical `narwhal_surface_samples` tool result in Rust from
/// the flat 12-double-per-pair output of `narwhal_pure_core_surface_samples_v1`:
/// `[P.xyz, dPdu.xyz, dPdv.xyz, normal.xyz]`.
///
/// Separately normalizes raw `dP/du` and `dP/dv` into `unit_tangent_u` and
/// `unit_tangent_v`, verifies the oriented unit normal against
/// `normalize(derivative_u x derivative_v)`, and refuses zero/parallel/non-finite
/// derivatives or singular/inconsistent normals.
pub fn assemble_samples(
    object_id: &str,
    domain_u: [f64; 2],
    domain_v: [f64; 2],
    normalized_uvs: &[[f64; 2]],
    raw_samples: &[f64],
    units: &str,
) -> Result<Value, &'static str> {
    if !crate::catalog::uuid(object_id) || units.is_empty() || units.len() > 64 {
        return Err("invalid_surface_sample_arguments");
    }
    if normalized_uvs.is_empty() || normalized_uvs.len() > MAX_PAIRS {
        return Err("invalid_surface_sample_count");
    }
    if !valid_domain(domain_u) || !valid_domain(domain_v) {
        return Err("invalid_surface_domain");
    }
    let Some(expected_len) = normalized_uvs.len().checked_mul(12) else {
        return Err("invalid_surface_samples");
    };
    if raw_samples.len() != expected_len || !raw_samples.iter().all(|x| x.is_finite()) {
        return Err("invalid_surface_samples");
    }

    let mut rows = Vec::with_capacity(normalized_uvs.len());
    for (&[fu, fv], chunk) in normalized_uvs.iter().zip(raw_samples.chunks_exact(12)) {
        let raw_u = map_fraction(domain_u, fu)?;
        let raw_v = map_fraction(domain_v, fv)?;
        let point = slice_vec3(chunk, 0).ok_or("invalid_surface_samples")?;
        let derivative_u = slice_vec3(chunk, 3).ok_or("invalid_surface_samples")?;
        let derivative_v = slice_vec3(chunk, 6).ok_or("invalid_surface_samples")?;
        let normal = slice_vec3(chunk, 9).ok_or("invalid_surface_samples")?;

        let unit_tangent_u = vec3_unitize(derivative_u).ok_or("singular_surface_derivative")?;
        let unit_tangent_v = vec3_unitize(derivative_v).ok_or("singular_surface_derivative")?;
        let cross = vec3_cross(unit_tangent_u, unit_tangent_v);
        let sin_angle = vec3_norm(cross);
        if !sin_angle.is_finite() || sin_angle <= SINGULAR_SIN_TOL {
            return Err("singular_surface_normal");
        }
        let expected_normal = vec3_unitize(cross).ok_or("singular_surface_normal")?;
        let normal_len = vec3_norm(normal);
        if !normal_len.is_finite() || (normal_len - 1.0).abs() > NORMAL_AGREEMENT_TOL {
            return Err("singular_surface_normal");
        }
        if vec3_dot(normal, expected_normal) < 1.0 - NORMAL_AGREEMENT_TOL {
            return Err("inconsistent_surface_normal");
        }

        rows.push(json!({
            "normalized_uv": [fu, fv],
            "raw_uv": [raw_u, raw_v],
            "point": point,
            "derivative_u": derivative_u,
            "derivative_v": derivative_v,
            "unit_tangent_u": unit_tangent_u,
            "unit_tangent_v": unit_tangent_v,
            "normal": normal
        }));
    }

    Ok(json!({
        "object_id": object_id,
        "available": true,
        "sample_count": rows.len(),
        "domain_u": domain_u,
        "domain_v": domain_v,
        "parameter_convention": "raw_surface_domain_from_normalized_uv_fractions",
        "derivative_convention": "raw_partial_derivatives_dP_du_and_dP_dv",
        "normal_convention": "unit_normalize_dP_du_cross_dP_dv_surface_orientation",
        "units": units,
        "geometry_changed": false,
        "samples": rows
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "123e4567-e89b-12d3-a456-426614174000";

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn schema_enforces_strict_bounds_and_no_extra_fields() {
        let schema = samples_schema();
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["object_id"]["format"], "uuid");
        assert_eq!(schema["properties"]["uv_pairs"]["minItems"], 1);
        assert_eq!(schema["properties"]["uv_pairs"]["maxItems"], 32);
        let required: Vec<_> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(required, ["object_id", "uv_pairs"]);
    }

    #[test]
    fn validate_samples_accepts_bounded_pairs_and_rejects_invalid() {
        assert_eq!(
            validate_samples(&map(json!({"object_id": UUID, "uv_pairs": [[0.25, 0.5]]}))),
            Ok(())
        );
        let max_pairs = vec![[0.5, 0.5]; MAX_PAIRS];
        assert_eq!(
            validate_samples(&map(json!({"object_id": UUID, "uv_pairs": max_pairs}))),
            Ok(())
        );
        let over_pairs = vec![[0.5, 0.5]; MAX_PAIRS + 1];
        for bad in [
            json!({"object_id": UUID}),
            json!({"uv_pairs": [[0.5, 0.5]]}),
            json!({"object_id": "bad", "uv_pairs": [[0.5, 0.5]]}),
            json!({"object_id": UUID, "uv_pairs": []}),
            json!({"object_id": UUID, "uv_pairs": over_pairs}),
            json!({"object_id": UUID, "uv_pairs": [[0.5]]}),
            json!({"object_id": UUID, "uv_pairs": [[0.5, 0.5, 0.5]]}),
            json!({"object_id": UUID, "uv_pairs": [[-0.01, 0.5]]}),
            json!({"object_id": UUID, "uv_pairs": [[0.5, 1.01]]}),
            json!({"object_id": UUID, "uv_pairs": [[true, 0.5]]}),
            json!({"object_id": UUID, "uv_pairs": [[0.5, "0.5"]]}),
            json!({"object_id": UUID, "uv_pairs": [[0.5, 0.5]], "extra": 1}),
        ] {
            assert_eq!(
                validate_samples(&map(bad.clone())),
                Err("invalid_surface_sample_arguments"),
                "{bad}"
            );
        }
    }
}
