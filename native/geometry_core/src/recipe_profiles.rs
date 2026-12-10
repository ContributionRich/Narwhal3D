//! Serialized profile curves for native recipe replay (`occt_backend.wire_from_curve`),
//! and the curve-driven kinds: extrusion, prism, revolve and planar_face.

use crate::recipe::{refuse, Refusal, Replay};
use serde_json::{Map, Value};
use std::ffi::c_void;

/// `occt_backend.CURVE_TYPES`.
pub const CURVE_TYPES: &[&str] = &["circle", "arc", "line", "polyline", "nurbs", "polycurve"];

extern "C" {
    fn narwhal_occt_adapter_replay_wire_circle(context: *mut c_void, v: *const f64) -> i32;
    fn narwhal_occt_adapter_replay_wire_arc(context: *mut c_void, v: *const f64) -> i32;
    fn narwhal_occt_adapter_replay_wire_polygon(
        context: *mut c_void,
        points: *const f64,
        count: usize,
        closed: u32,
    ) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_replay_wire_bspline(
        context: *mut c_void,
        poles: *const f64,
        weights: *const f64,
        pole_count: usize,
        knots: *const f64,
        mults: *const i32,
        knot_count: usize,
        degree: i32,
        kinks: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_wire_join(context: *mut c_void, count: usize) -> i32;
    fn narwhal_occt_adapter_replay_extrusion(
        context: *mut c_void,
        d: *const f64,
        mode: u32,
        both: u32,
        solid: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_prism(
        context: *mut c_void,
        d: *const f64,
        both: u32,
        solid: u32,
        split_at_tangents: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_extrude_to_boundary(
        context: *mut c_void,
        d: *const f64,
        source_kind: u32,
        solid: u32,
        split_at_tangents: u32,
        reason: *mut u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_revolve(context: *mut c_void, v: *const f64) -> i32;
    fn narwhal_occt_adapter_replay_planar_face(context: *mut c_void, count: usize) -> i32;
}

fn finite(value: &Value, what: &str) -> Result<f64, Refusal> {
    value
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| refuse(format!("{what} is not a finite number")))
}

pub(crate) fn vec3(value: Option<&Value>, what: &str) -> Result<[f64; 3], Refusal> {
    let items = value
        .and_then(Value::as_array)
        .filter(|a| a.len() == 3)
        .ok_or_else(|| refuse(format!("{what} must be 3 numbers")))?;
    Ok([
        finite(&items[0], what)?,
        finite(&items[1], what)?,
        finite(&items[2], what)?,
    ])
}

/// Python truthiness of an optional recipe flag (`bool(recipe.get(key, default))`).
pub(crate) fn truthy(value: Option<&Value>, default: bool) -> bool {
    match value {
        None => default,
        Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `occt_backend._knot_arrays`: rhino3dm's flat knots to OCCT values + multiplicities.
pub fn knot_arrays(flat: &[f64]) -> Result<(Vec<f64>, Vec<i32>), Refusal> {
    let mut values: Vec<f64> = Vec::new();
    let mut mults: Vec<i32> = Vec::new();
    for &k in flat {
        match values.last() {
            Some(&last) if (k - last).abs() <= 1e-12 => *mults.last_mut().unwrap() += 1,
            _ => {
                values.push(k);
                mults.push(1);
            }
        }
    }
    if values.is_empty() {
        return Err(refuse("a curve recipe has no knots"));
    }
    mults[0] += 1;
    *mults.last_mut().unwrap() += 1;
    Ok((values, mults))
}

fn check(replay: &Replay, status: i32, ctype: &str) -> Result<(), Refusal> {
    replay.check(status, &format!("{ctype} profile"))
}

fn points(value: Option<&Value>, what: &str) -> Result<Vec<[f64; 3]>, Refusal> {
    let items = value
        .and_then(Value::as_array)
        .ok_or_else(|| refuse(format!("{what} must be a list of points")))?;
    items.iter().map(|p| vec3(Some(p), what)).collect()
}

/// Push one wire for a serialized curve dict (any of CURVE_TYPES).
pub(crate) fn push_curve(replay: &Replay, value: &Value) -> Result<(), Refusal> {
    let profile = value
        .as_object()
        .ok_or_else(|| refuse("a profile must be a dict"))?;
    let ctype = match profile.get("ctype") {
        Some(Value::String(c)) if CURVE_TYPES.contains(&c.as_str()) => c.as_str(),
        other => {
            return Err(refuse(format!(
                "no OCCT builder for a {} profile; supported are {}",
                other.map_or("None".into(), Value::to_string),
                CURVE_TYPES.join(", ")
            )))
        }
    };
    let ctx = replay.context();
    let num = |key: &str| -> Result<f64, Refusal> {
        finite(
            profile
                .get(key)
                .ok_or_else(|| refuse(format!("a {ctype:?} profile is missing '{key}'")))?,
            key,
        )
    };
    let v3 = |key: &str| -> Result<[f64; 3], Refusal> {
        if !profile.contains_key(key) {
            return Err(refuse(format!("a {ctype:?} profile is missing '{key}'")));
        }
        vec3(profile.get(key), key)
    };
    match ctype {
        "polycurve" => {
            let segments = profile
                .get("segments")
                .and_then(Value::as_array)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| refuse("a 'polycurve' profile has no segments"))?;
            if segments
                .iter()
                .any(|s| s.get("ctype").and_then(Value::as_str) == Some("polycurve"))
            {
                return Err(refuse(
                    "a 'polycurve' profile must be flat (no nested polycurves)",
                ));
            }
            push_joined(replay, segments)
        }
        "circle" => {
            let (c, n, r) = (v3("center")?, v3("normal")?, num("radius")?);
            let v = [c[0], c[1], c[2], n[0], n[1], n[2], r];
            check(
                replay,
                unsafe { narwhal_occt_adapter_replay_wire_circle(ctx, v.as_ptr()) },
                ctype,
            )
        }
        "arc" => {
            let (c, n, x) = (v3("center")?, v3("normal")?, v3("xaxis")?);
            let v = [
                c[0],
                c[1],
                c[2],
                n[0],
                n[1],
                n[2],
                x[0],
                x[1],
                x[2],
                num("radius")?,
                num("start")?,
                num("end")?,
            ];
            check(
                replay,
                unsafe { narwhal_occt_adapter_replay_wire_arc(ctx, v.as_ptr()) },
                ctype,
            )
        }
        "line" | "polyline" => {
            let mut seq = if ctype == "polyline" {
                if !profile.contains_key("points") {
                    return Err(refuse("a \"polyline\" profile is missing 'points'"));
                }
                points(profile.get("points"), "points")?
            } else {
                vec![v3("a")?, v3("b")?]
            };
            // A closed polyline repeats its first point; OCCT closes the wire itself.
            let closed = seq.len() > 2 && {
                let (a, b) = (seq[0], seq[seq.len() - 1]);
                (0..3).map(|i| (a[i] - b[i]).abs()).fold(0.0, f64::max) < 1e-12
            };
            if closed {
                seq.pop();
            }
            if seq.is_empty() {
                return Err(refuse(format!("a {ctype:?} profile has no points")));
            }
            let flat: Vec<f64> = seq.iter().flatten().copied().collect();
            check(
                replay,
                unsafe {
                    narwhal_occt_adapter_replay_wire_polygon(
                        ctx,
                        flat.as_ptr(),
                        seq.len(),
                        u32::from(closed),
                    )
                },
                ctype,
            )
        }
        _ => push_nurbs(replay, profile),
    }
}

fn push_nurbs(replay: &Replay, profile: &Map<String, Value>) -> Result<(), Refusal> {
    let poles = points(profile.get("poles"), "poles")
        .map_err(|_| refuse("a \"nurbs\" profile is missing 'poles'"))?;
    let weights: Vec<f64> = match profile.get("weights") {
        None | Some(Value::Null) => vec![1.0; poles.len()],
        Some(Value::Array(w)) if w.is_empty() => vec![1.0; poles.len()],
        Some(Value::Array(w)) => w
            .iter()
            .map(|x| finite(x, "weights"))
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(refuse("a \"nurbs\" profile's weights must be a list")),
    };
    if weights.len() != poles.len() {
        return Err(refuse(
            "a \"nurbs\" profile has a different number of weights and poles",
        ));
    }
    let knots: Vec<f64> = profile
        .get("knots")
        .and_then(Value::as_array)
        .ok_or_else(|| refuse("a \"nurbs\" profile is missing 'knots'"))?
        .iter()
        .map(|x| finite(x, "knots"))
        .collect::<Result<_, _>>()?;
    let (values, mults) = knot_arrays(&knots)?;
    let degree = profile
        .get("degree")
        .and_then(Value::as_i64)
        .filter(|d| (1..=25).contains(d))
        .ok_or_else(|| refuse("a \"nurbs\" profile has no valid integer 'degree'"))?;
    // Versioned at the profile: missing/zero keeps the historical one-edge reading;
    // 1 splits G1 kinks; 2 also splits tangent-continuous interior span joints (OURS).
    let kinks = match profile.get("extrusion_kinks") {
        None => 0,
        Some(v) if v.is_i64() && matches!(v.as_i64(), Some(0..=2)) => {
            v.as_i64().unwrap_or(0) as u32
        }
        Some(other) => {
            return Err(refuse(format!(
                "unsupported extrusion kink recipe version {other}"
            )))
        }
    };
    let flat: Vec<f64> = poles.iter().flatten().copied().collect();
    let status = unsafe {
        narwhal_occt_adapter_replay_wire_bspline(
            replay.context(),
            flat.as_ptr(),
            weights.as_ptr(),
            poles.len(),
            values.as_ptr(),
            mults.as_ptr(),
            values.len(),
            degree as i32,
            kinks,
        )
    };
    check(replay, status, "nurbs")
}

/// `occt_backend.wire_from_curves`: one wire through several serialized curves, in order.
pub(crate) fn push_joined(replay: &Replay, curves: &[Value]) -> Result<(), Refusal> {
    if curves.is_empty() {
        return Err(refuse("a boundary loop has no curves"));
    }
    for curve in curves {
        push_curve(replay, curve)?;
    }
    let status = unsafe { narwhal_occt_adapter_replay_wire_join(replay.context(), curves.len()) };
    replay.check(status, "joined boundary")
}

/// The curve-driven kinds. Returns Ok(false) when `kind` is not one of them.
pub(crate) fn eval_profile_kind(
    replay: &Replay,
    kind: &str,
    recipe: &Map<String, Value>,
    operand: &mut dyn FnMut(&Value) -> Result<(), Refusal>,
) -> Result<bool, Refusal> {
    let need = |key: &str| {
        recipe
            .get(key)
            .ok_or_else(|| refuse(format!("the {kind:?} recipe is missing '{key}'")))
    };
    match kind {
        "extrusion" => {
            if crate::recipe_composite::eval_tapered_extrusion(replay, recipe)? {
                return Ok(true);
            }
            let profile = need("profile")?;
            let d = vec3(Some(need("dir")?), "dir")?;
            let options = ["both", "solid", "draft"]
                .iter()
                .any(|k| recipe.contains_key(*k));
            let mode = u32::from(options);
            if options {
                let draft = recipe.get("draft");
                let tapered = match draft {
                    None | Some(Value::Null) => false,
                    Some(Value::Bool(b)) => *b,
                    Some(v) => v.as_f64() != Some(0.0),
                };
                debug_assert!(
                    !tapered,
                    "tapered extrusions are replayed by recipe_composite"
                );
                if (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() <= 0.0 {
                    return Err(refuse("the extrusion distance is zero"));
                }
            }
            push_curve(replay, profile)?;
            let both = u32::from(truthy(recipe.get("both"), false));
            let solid = u32::from(truthy(recipe.get("solid"), true));
            let status = unsafe {
                narwhal_occt_adapter_replay_extrusion(
                    replay.context(),
                    d.as_ptr(),
                    mode,
                    both,
                    solid,
                )
            };
            replay.check(status, kind)?;
        }
        "prism" => {
            let d = vec3(Some(need("dir")?), "dir")?;
            operand(need("a")?)?;
            if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= 0.0 {
                return Err(refuse("the extrusion distance is zero"));
            }
            let both = u32::from(truthy(recipe.get("both"), false));
            let solid = u32::from(truthy(recipe.get("solid"), true));
            let split_at_tangents = u32::from(truthy(recipe.get("split_at_tangents"), false));
            let status = unsafe {
                narwhal_occt_adapter_replay_prism(
                    replay.context(),
                    d.as_ptr(),
                    both,
                    solid,
                    split_at_tangents,
                )
            };
            replay.check(status, kind)?;
        }
        "extrude_to_boundary" => {
            if truthy(recipe.get("both"), false) {
                return Err(refuse("ToBoundary cannot be combined with BothSides"));
            }
            let tapered = match recipe.get("draft") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(v) => v.as_f64() != Some(0.0),
            };
            if tapered {
                return Err(refuse("ToBoundary cannot be combined with DraftAngle yet"));
            }
            let source_kind = match recipe.get("source_kind") {
                None | Some(Value::Null) => 0u32,
                Some(Value::String(s)) if s == "curve" => 0u32,
                Some(Value::String(s)) if s == "shape" => 1u32,
                Some(other) => {
                    return Err(refuse(format!(
                        "unsupported boundary extrusion source_kind {other}"
                    )))
                }
            };
            let d = vec3(Some(need("dir")?), "dir")?;
            if (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() <= 1e-12 {
                return Err(refuse("the extrusion direction is zero"));
            }
            let source = need("source")?;
            let boundary = need("boundary")?;
            if source_kind == 0 {
                push_curve(replay, source)?;
            } else {
                operand(source)?;
            }
            operand(boundary)?;
            let solid = u32::from(truthy(recipe.get("solid"), true));
            let split_at_tangents = u32::from(truthy(recipe.get("split_at_tangents"), false));
            let mut reason: u32 = 0;
            let status = unsafe {
                narwhal_occt_adapter_replay_extrude_to_boundary(
                    replay.context(),
                    d.as_ptr(),
                    source_kind,
                    solid,
                    split_at_tangents,
                    &mut reason,
                )
            };
            if status != 0 {
                if let Some(msg) = match reason {
                    1 => Some("extrude_to_boundary: the extrusion direction is zero"),
                    2 => Some("extrude_to_boundary: source or boundary has an invalid bounding box"),
                    3 => Some(
                        "extrude_to_boundary: boundary is not reached along the extrusion direction",
                    ),
                    4 => Some("extrude_to_boundary: boundary does not split the extrusion"),
                    5 => Some("extrude_to_boundary: no split piece touches the source profile"),
                    6 => Some(
                        "extrude_to_boundary: boundary splits the extrusion into multiple pieces touching the profile (ambiguous)",
                    ),
                    7 => Some("extrude_to_boundary: resulting solid is not airtight"),
                    _ => None,
                } {
                    return Err(refuse(msg));
                }
                replay.check(status, kind)?;
            }
        }
        "revolve" => {
            let profile = need("profile")?;
            let origin = vec3(Some(need("origin")?), "origin")?;
            let axis = vec3(Some(need("axis")?), "axis")?;
            let angle = finite(need("angle")?, "angle")?;
            if !(0.0 < angle.abs() && angle.abs() <= 360.0) {
                return Err(refuse(format!(
                    "revolve: angle {angle} must be in (0, 360] degrees"
                )));
            }
            push_curve(replay, profile)?;
            let v = [
                origin[0], origin[1], origin[2], axis[0], axis[1], axis[2], angle,
            ];
            let status =
                unsafe { narwhal_occt_adapter_replay_revolve(replay.context(), v.as_ptr()) };
            replay.check(status, kind)?;
        }
        "planar_face" => {
            let loops = need("loops")?
                .as_array()
                .filter(|l| !l.is_empty())
                .ok_or_else(|| refuse("a planar face needs at least its outer boundary"))?;
            let shrink = crate::recipe_surfaces::optional_bool(recipe, kind, "shrink")?;
            for boundary in loops {
                let curves = boundary
                    .as_array()
                    .ok_or_else(|| refuse("a planar-face loop must be a list of curves"))?;
                push_joined(replay, curves)?;
            }
            let status =
                unsafe { narwhal_occt_adapter_replay_planar_face(replay.context(), loops.len()) };
            replay.check(status, kind)?;
            if shrink {
                crate::recipe_surfaces::shrink_top(replay, kind)?;
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_knots_fold_to_occt_multiplicities() {
        // A 9-pole degree-2 circle: 10 SDK knots -> 5 values, end mults bumped.
        let (k, m) = knot_arrays(&[0., 0., 1., 1., 2., 2., 3., 3., 4., 4.]).unwrap();
        assert_eq!(k, vec![0., 1., 2., 3., 4.]);
        assert_eq!(m, vec![3, 2, 2, 2, 3]);
        assert!(knot_arrays(&[]).is_err());
        let (k, m) = knot_arrays(&[0.0, 1e-13, 1.0]).unwrap();
        assert_eq!((k.len(), m), (2, vec![3, 2]));
    }

    #[test]
    fn truthiness_matches_python() {
        assert!(truthy(None, true));
        assert!(!truthy(Some(&Value::from(0)), true));
        assert!(truthy(Some(&Value::from(2)), false));
        assert!(!truthy(Some(&Value::Null), true));
        assert!(!truthy(Some(&Value::from("")), true));
    }
}
