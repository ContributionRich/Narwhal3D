//! Serialized profile curves for native recipe replay (`occt_backend.wire_from_curve`),
//! and the curve-driven kinds: extrusion, prism, revolve and planar_face.

use crate::recipe::{refuse, Refusal, Replay};
use serde_json::{Map, Value};
use std::ffi::c_void;

/// `occt_backend.CURVE_TYPES`.
pub const CURVE_TYPES: &[&str] = &["circle", "arc", "line", "polyline", "nurbs", "polycurve"];

extern "C" {
    fn narwhal_occt_adapter_replay_promote_wire(context: *mut c_void) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_split_face(
        face: *const u8,
        face_length: usize,
        tool_data: *const *const u8,
        tool_lengths: *const usize,
        tool_count: usize,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_section(
        context: *mut c_void,
        tol: f64,
        points: *mut f64,
        capacity: usize,
        count: *mut usize,
        edges: *mut u64,
    ) -> i32;
    fn narwhal_occt_adapter_replay_shape_section(
        context: *mut c_void,
        values: *mut f64,
        capacity: usize,
        count: *mut usize,
        curves: *mut u64,
    ) -> i32;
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
        reason: *mut u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_extrude_to_boundary(
        context: *mut c_void,
        d: *const f64,
        source_kind: u32,
        solid: u32,
        split_at_tangents: u32,
        reason: *mut u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_extrude_curve_to_covering_boundary(
        context: *mut c_void,
        d: *const f64,
        reason: *mut u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_extrude_to_covering_boundary(
        context: *mut c_void,
        d: *const f64,
        solid: u32,
        reason: *mut u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_extrude_to_point(
        context: *mut c_void,
        apex: *const f64,
        solid: u32,
        reason: *mut u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_revolve(context: *mut c_void, v: *const f64) -> i32;
    fn narwhal_occt_adapter_replay_planar_face(
        context: *mut c_void,
        count: usize,
        reason: *mut u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_infinite_plane(context: *mut c_void) -> i32;
    fn narwhal_occt_adapter_replay_plane_section(context: *mut c_void, plane: *const f64) -> i32;
}

/// Why `extrude_to_boundary` with `covered` is refused, by the kernel's reason (from 1).
/// ExtrudeSrfToBoundary shows these words, ExtrudeCrv with "curve" for "surface".
pub const COVERED_REFUSALS: [&str; 9] = [
    "the surface to extrude must have exactly one face",
    "the surface or the boundary has no finite bounds",
    "the boundary is not reached in this direction",
    "the surface cannot be extruded in this direction",
    "the boundary cuts the surface itself",
    "the boundary does not fully cover the extrusion",
    "a part of the boundary ends inside the extrusion",
    "the boundary folds back over the extrusion",
    "the result is not an airtight solid",
];

const PLANAR_LOOP_VALID: u32 = 0;
const PLANAR_LOOP_HOLE_CROSSES_OUTER: u32 = 1;
const PLANAR_LOOP_HOLE_TOUCHES_OUTER: u32 = 2;
const PLANAR_LOOP_HOLE_OUTSIDE_OUTER: u32 = 3;
const PLANAR_LOOP_HOLES_INTERSECT: u32 = 4;
const PLANAR_LOOP_HOLE_INSIDE_HOLE: u32 = 5;
const PLANAR_LOOP_HOLE_NOT_COPLANAR: u32 = 6;
const PLANAR_LOOP_INVALID: u32 = 7;

pub(crate) fn planar_loop_refusal(kind: &str, reason: u32) -> Option<Refusal> {
    let detail = match reason {
        PLANAR_LOOP_HOLE_CROSSES_OUTER => "the hole boundary crosses the outer boundary",
        PLANAR_LOOP_HOLE_TOUCHES_OUTER => "the hole boundary touches the outer boundary",
        PLANAR_LOOP_HOLE_OUTSIDE_OUTER => "the hole boundary is outside the outer boundary",
        PLANAR_LOOP_HOLES_INTERSECT => "two hole boundaries intersect or touch",
        PLANAR_LOOP_HOLE_INSIDE_HOLE => "a hole boundary is inside another hole",
        PLANAR_LOOP_HOLE_NOT_COPLANAR => {
            "the hole boundary is not coplanar with the outer boundary"
        }
        PLANAR_LOOP_INVALID => {
            "the hole boundary could not be validated against the outer boundary"
        }
        _ => return None,
    };
    Some(Refusal {
        code: crate::ERROR_POLICY_REFUSED,
        detail: format!("the {kind:?} recipe: {detail}"),
    })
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

/// `occt_backend.wire_from_curve` (`joined` 0: one serialized curve dict) and
/// `wire_from_curves` (`joined` 1: a list of them, joined in order) as exact BinTools bytes.
pub fn wire_bytes(json: &[u8], joined: bool) -> Result<Vec<u8>, Refusal> {
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the curve is not valid JSON: {e}")))?;
    let replay = Replay::new(false)?;
    if joined {
        let curves = value
            .as_array()
            .ok_or_else(|| refuse("joined curves must be a list"))?;
        push_joined(&replay, curves)?;
    } else {
        push_curve(&replay, &value)?;
    }
    let status = unsafe { narwhal_occt_adapter_replay_promote_wire(replay.context()) };
    replay.check(status, "wire")?;
    crate::recipe::serialize_top(&replay)
}

/// Exact BinTools bytes of the wire for a serialized curve (`joined` = 0, a CURVE_TYPES
/// dict as UTF-8 JSON) or for a list of them joined in order (`joined` = 1). Returns the byte
/// count, copying only when `capacity` holds it (the wire is rebuilt per call: it is cheap
/// and exact); a negative error with a NUL-terminated `detail` naming the refusal.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` bytes,
/// `detail` writable for `detail_capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_wire_from_curve_v1(
    input: *const u8,
    input_length: usize,
    joined: u32,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::recipe::write_detail(detail, detail_capacity, "");
        if input_length == 0
            || joined > 1
            || !crate::span_metadata_is_valid(input, input_length)
            || !crate::output_metadata_is_valid(output, capacity)
        {
            return crate::ERROR_INVALID_ARGUMENT;
        }
        if input_length > crate::MAX_BUFFER_BYTES {
            return crate::ERROR_LIMIT_EXCEEDED;
        }
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match wire_bytes(json, joined == 1) {
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
            Ok(bytes) => {
                if capacity >= bytes.len() {
                    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                }
                bytes.len() as i64
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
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
        "infinite_plane" => {
            operand(need("a")?)?;
            let status = unsafe { narwhal_occt_adapter_replay_infinite_plane(replay.context()) };
            if crate::adapter_error(status) == crate::ERROR_POLICY_REFUSED {
                return Err(Refusal {
                    code: crate::ERROR_POLICY_REFUSED,
                    detail: "the \"infinite_plane\" recipe: the operand is not one planar face"
                        .into(),
                });
            }
            replay.check(status, kind)?;
        }
        // The clipping-plane section fill (display only, never recorded on an object): the
        // exact planar face(s) where the plane through `origin` with `normal` cuts the
        // operand solid -- OCCT Common of the solid and the plane face, so curved walls
        // give exact circle/curve boundaries. Refused when it cuts no solid.
        "plane_section" => {
            let o = vec3(Some(need("origin")?), "origin")?;
            let n = vec3(Some(need("normal")?), "normal")?;
            if n[0] * n[0] + n[1] * n[1] + n[2] * n[2] <= 1e-24 {
                return Err(refuse("the plane_section normal is zero"));
            }
            operand(need("a")?)?;
            let plane = [o[0], o[1], o[2], n[0], n[1], n[2]];
            let status = unsafe {
                narwhal_occt_adapter_replay_plane_section(replay.context(), plane.as_ptr())
            };
            if crate::adapter_error(status) == crate::ERROR_POLICY_REFUSED {
                return Err(Refusal {
                    code: crate::ERROR_POLICY_REFUSED,
                    detail: "the \"plane_section\" recipe: the plane cuts no solid of the operand"
                        .into(),
                });
            }
            replay.check(status, kind)?;
        }
        "prism" => {
            let d = vec3(Some(need("dir")?), "dir")?;
            operand(need("a")?)?;
            if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= 0.0 {
                return Err(refuse("the extrusion distance is zero"));
            }
            // ExtrudeSrfTapered (#1219): the base face's outer wire is drafted by
            // the exact OCCT MakeDraft; a zero draft stays the plain prism.
            if crate::recipe_composite::eval_drafted_prism(replay, recipe)? {
                return Ok(true);
            }
            let both = u32::from(truthy(recipe.get("both"), false));
            let solid = u32::from(truthy(recipe.get("solid"), true));
            let split_at_tangents = u32::from(truthy(recipe.get("split_at_tangents"), false));
            let mut reason: u32 = PLANAR_LOOP_VALID;
            let status = unsafe {
                narwhal_occt_adapter_replay_prism(
                    replay.context(),
                    d.as_ptr(),
                    both,
                    solid,
                    split_at_tangents,
                    &mut reason,
                )
            };
            if status != 0 {
                if let Some(refusal) = planar_loop_refusal(kind, reason) {
                    return Err(refusal);
                }
                // Name the two refusals as the retired Python make_prism did; codes unchanged.
                match crate::adapter_error(status) {
                    code @ crate::ERROR_POLICY_REFUSED => {
                        return Err(Refusal {
                            code,
                            detail:
                                "the \"prism\" recipe: the solid extrusion is invalid or self-intersecting"
                                    .into(),
                        })
                    }
                    code @ crate::ERROR_KERNEL_FAILURE => {
                        return Err(Refusal {
                            code,
                            detail: "the \"prism\" recipe: the extrusion did not complete".into(),
                        })
                    }
                    _ => replay.check(status, kind)?,
                }
            }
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
            // ExtrudeCrvAlongCrv ToBoundary on a curved path: the exact sweep is built
            // first and split as is (source_kind 2, the profile only anchors the piece).
            let sweep = recipe.get("sweep").filter(|v| !v.is_null());
            let source_kind = match recipe.get("source_kind") {
                _ if sweep.is_some() => 2u32,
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
            if truthy(recipe.get("covered"), false) {
                // ExtrudeSrfToBoundary: one face, and a boundary that covers its extrusion.
                // ExtrudeCrv ToBoundary: a curve, which gives walls only.
                let curve = source_kind == 0;
                let solid = truthy(recipe.get("solid"), true);
                if source_kind == 2
                    || (curve && solid)
                    || truthy(recipe.get("split_at_tangents"), false)
                {
                    return Err(refuse(
                        "'covered' needs a \"shape\" source, or a curve with \"solid\" false, \
                         without split_at_tangents",
                    ));
                }
                if curve {
                    push_curve(replay, source)?;
                } else {
                    operand(source)?;
                }
                operand(boundary)?;
                let mut reason: u32 = 0;
                let (context, d) = (replay.context(), d.as_ptr());
                let status = unsafe {
                    if curve {
                        narwhal_occt_adapter_replay_extrude_curve_to_covering_boundary(
                            context,
                            d,
                            &mut reason,
                        )
                    } else {
                        narwhal_occt_adapter_replay_extrude_to_covering_boundary(
                            context,
                            d,
                            u32::from(solid),
                            &mut reason,
                        )
                    }
                };
                if let Some(why) = COVERED_REFUSALS.get((reason as usize).wrapping_sub(1)) {
                    let why = if curve {
                        why.replace("surface", "curve")
                    } else {
                        (*why).into()
                    };
                    return Err(refuse(format!("extrude_to_boundary: {why}")));
                }
                replay.check(status, kind)?;
                return Ok(true);
            }
            if source_kind == 1 {
                operand(source)?;
            } else {
                push_curve(replay, source)?;
            }
            if let Some(sweep) = sweep {
                operand(sweep)?;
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
        "extrude_to_point" => {
            let profile = need("profile")?;
            let apex = vec3(Some(need("apex")?), "apex")?;
            let solid = u32::from(truthy(recipe.get("solid"), true));
            push_curve(replay, profile)?;
            let mut reason = 0u32;
            let status = unsafe {
                narwhal_occt_adapter_replay_extrude_to_point(
                    replay.context(),
                    apex.as_ptr(),
                    solid,
                    &mut reason,
                )
            };
            if status != 0 {
                if let Some(msg) = match reason {
                    1 => Some("extrude_to_point: apex lies in the profile curve's plane"),
                    2 => Some("extrude_to_point: resulting shape is invalid or self-intersecting"),
                    3 => Some("extrude_to_point: resulting solid is not airtight"),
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
            let mut reason: u32 = PLANAR_LOOP_VALID;
            let status = unsafe {
                narwhal_occt_adapter_replay_planar_face(replay.context(), loops.len(), &mut reason)
            };
            if status != 0 {
                if let Some(refusal) = planar_loop_refusal(kind, reason) {
                    return Err(refusal);
                }
                replay.check(status, kind)?;
            }
            if shrink {
                crate::recipe_surfaces::shrink_top(replay, kind)?;
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// `occt_backend.curve_shape_intersection`: where the serialized curve meets the shape.
/// Input JSON `{"shape": <recipe>, "profile": <curve>, "tol": <distance>}`.
fn curve_section(json: &[u8], capacity: usize, points: *mut f64) -> Result<(usize, u64), Refusal> {
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the curve section input is not JSON: {e}")))?;
    let Some(input) = value.as_object() else {
        return Err(refuse("the curve section input must be a dict"));
    };
    let shape = input
        .get("shape")
        .ok_or_else(|| refuse("the curve section input is missing 'shape'"))?;
    let profile = input
        .get("profile")
        .ok_or_else(|| refuse("the curve section input is missing 'profile'"))?;
    let tol = match input.get("tol") {
        None => 1e-7,
        Some(v) => finite(v, "tol")?,
    };
    if tol < 0.0 {
        return Err(refuse("the curve section 'tol' must not be negative"));
    }
    let replay = Replay::new(false)?;
    crate::recipe::eval(&replay, shape, 0)?;
    push_curve(&replay, profile)?;
    let (mut count, mut edges) = (0usize, 0u64);
    let status = unsafe {
        narwhal_occt_adapter_replay_section(
            replay.context(),
            tol,
            points,
            capacity,
            &mut count,
            &mut edges,
        )
    };
    if status == 1 {
        return Ok((count, edges));
    }
    if crate::adapter_error(status) == crate::ERROR_KERNEL_FAILURE && status != 0 {
        return Err(Refusal {
            code: crate::ERROR_KERNEL_FAILURE,
            detail: "the curve/shape section failed".into(),
        });
    }
    replay.check(status, "section")?;
    Ok((count, edges))
}

/// Exact curve/shape crossings (BRepAlgoAPI_Section), trims honoured.
///
/// Writes up to `capacity` XYZ points to `points` and the section-edge count to `edges`,
/// and returns the number of points; a return larger than `capacity` means nothing was
/// written and the caller retries with that capacity. A refusal returns a negative code
/// and a NUL-terminated message in `detail`.
///
/// # Safety
///
/// `input` readable for `input_length` bytes; `points` writable for `3 * capacity` doubles
/// when `capacity > 0`; `edges` one writable u64; `detail` writable for `detail_capacity`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_curve_section_v1(
    input: *const u8,
    input_length: usize,
    points: *mut f64,
    capacity: usize,
    edges: *mut u64,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    crate::recipe::write_detail(detail, detail_capacity, "");
    if input_length == 0
        || !crate::span_metadata_is_valid(input, input_length)
        || edges.is_null()
        || !(edges as usize).is_multiple_of(std::mem::align_of::<u64>())
        || (capacity != 0
            && (points.is_null() || !(points as usize).is_multiple_of(std::mem::align_of::<f64>())))
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    if input_length > crate::MAX_BUFFER_BYTES || capacity > crate::MAX_BUFFER_BYTES / 24 {
        return crate::ERROR_LIMIT_EXCEEDED;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match curve_section(json, capacity, points) {
            Ok((count, n_edges)) => {
                unsafe { edges.write(n_edges) };
                count as i64
            }
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

/// The adapter's flat section record, back to `occt_backend._edge_recipe`'s exact dicts.
fn section_curves(values: &[f64], expected: u64) -> Result<Vec<Value>, Refusal> {
    let broken = || Refusal {
        code: crate::ERROR_UNEXPECTED_FAILURE,
        detail: "the native surface section returned a malformed curve record".into(),
    };
    let xyz = |v: &[f64]| Value::from(vec![v[0], v[1], v[2]]);
    let mut curves = Vec::new();
    let mut at = 0usize;
    while at < values.len() {
        let rest = &values[at..];
        let curve = match rest[0] as i64 {
            1 if rest.len() >= 7 => {
                at += 7;
                serde_json::json!({"ctype": "line", "a": xyz(&rest[1..4]), "b": xyz(&rest[4..7])})
            }
            2 if rest.len() >= 13 => {
                at += 13;
                serde_json::json!({"ctype": "arc", "center": xyz(&rest[1..4]),
                    "normal": xyz(&rest[4..7]), "xaxis": xyz(&rest[7..10]),
                    "radius": rest[10], "start": rest[11], "end": rest[12]})
            }
            3 if rest.len() >= 4 => {
                let (degree, poles, knots) = (rest[1] as usize, rest[2] as usize, rest[3] as usize);
                let size = 4 + 4 * poles + knots;
                if rest.len() < size {
                    return Err(broken());
                }
                let body = &rest[4..size];
                at += size;
                serde_json::json!({"ctype": "nurbs", "degree": degree,
                    "poles": body[..3 * poles].chunks(3).map(xyz).collect::<Vec<_>>(),
                    "weights": body[3 * poles..4 * poles].to_vec(),
                    "knots": body[4 * poles..].to_vec(), "periodic": false})
            }
            _ => return Err(broken()),
        };
        curves.push(curve);
    }
    if curves.len() as u64 != expected {
        return Err(broken());
    }
    Ok(curves)
}

/// `occt_backend.shape_section`: the exact curves where two shapes meet.
/// Input JSON `{"a": <recipe>, "b": <recipe>}`; output a JSON list of curve recipes.
fn shape_section(json: &[u8]) -> Result<Vec<u8>, Refusal> {
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the surface section input is not JSON: {e}")))?;
    let Some(input) = value.as_object() else {
        return Err(refuse("the surface section input must be a dict"));
    };
    let a = input
        .get("a")
        .ok_or_else(|| refuse("the surface section input is missing 'a'"))?;
    let b = input
        .get("b")
        .ok_or_else(|| refuse("the surface section input is missing 'b'"))?;
    let replay = Replay::new(false)?;
    crate::recipe::eval(&replay, a, 0)?;
    crate::recipe::eval(&replay, b, 0)?;
    let mut values = vec![0.0f64; 4096];
    loop {
        let (mut count, mut curves) = (0usize, 0u64);
        let status = unsafe {
            narwhal_occt_adapter_replay_shape_section(
                replay.context(),
                values.as_mut_ptr(),
                values.len(),
                &mut count,
                &mut curves,
            )
        };
        if status == 1 {
            if count > crate::MAX_BUFFER_BYTES / 8 {
                return Err(Refusal {
                    code: crate::ERROR_LIMIT_EXCEEDED,
                    detail: "the surface section result is too large".into(),
                });
            }
            values.resize(count, 0.0);
            continue;
        }
        if crate::adapter_error(status) == crate::ERROR_KERNEL_FAILURE && status != 0 {
            return Err(Refusal {
                code: crate::ERROR_KERNEL_FAILURE,
                detail: "the surface/surface section did not converge".into(),
            });
        }
        replay.check(status, "section")?;
        let curves = section_curves(&values[..count], curves)?;
        return serde_json::to_vec(&curves).map_err(|e| Refusal {
            code: crate::ERROR_UNEXPECTED_FAILURE,
            detail: format!("the surface section result could not be encoded: {e}"),
        });
    }
}

/// Exact surface/surface intersection curves (BRepAlgoAPI_Section with Approximation).
///
/// Writes the UTF-8 JSON list of curve recipes (`line`, `arc`, `nurbs`, as
/// `occt_backend._edge_recipe`) to `output` and returns its byte length; a return larger
/// than `capacity` means nothing was written and the caller retries with that capacity.
/// A refusal returns a negative code and a NUL-terminated message in `detail`.
///
/// # Safety
///
/// `input` readable for `input_length` bytes; `output` writable for `capacity` bytes when
/// `capacity > 0`; `detail` writable for `detail_capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_shape_section_v1(
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    crate::recipe::write_detail(detail, detail_capacity, "");
    if input_length == 0
        || !crate::span_metadata_is_valid(input, input_length)
        || !crate::output_metadata_is_valid(output, capacity)
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    if input_length > crate::MAX_BUFFER_BYTES || capacity > crate::MAX_BUFFER_BYTES {
        return crate::ERROR_LIMIT_EXCEEDED;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match shape_section(json) {
            Ok(bytes) => {
                if bytes.len() <= capacity && !bytes.is_empty() {
                    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                }
                bytes.len() as i64
            }
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

/// `occt_backend.split_face`: the pieces of a face (BinTools) cut by `tool_count` tool
/// wires (BinTools spans) lying in it, via OCCT's exact splitter. Returns the byte length
/// of a BinTools compound of the pieces; a return larger than `capacity` means nothing was
/// written and the caller retries with that capacity.
///
/// # Safety
///
/// Every span must be readable for its length; `tool_data`/`tool_lengths` hold
/// `tool_count` entries; `output` is writable for `capacity` bytes when nonzero.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_split_face_v1(
    face: *const u8,
    face_length: usize,
    tool_data: *const *const u8,
    tool_lengths: *const usize,
    tool_count: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if face_length == 0
        || face_length > crate::MAX_BUFFER_BYTES
        || capacity > crate::MAX_BUFFER_BYTES
    {
        return crate::ERROR_LIMIT_EXCEEDED;
    }
    if !crate::span_metadata_is_valid(face, face_length)
        || !crate::output_metadata_is_valid(output, capacity)
        || (tool_count != 0 && (tool_data.is_null() || tool_lengths.is_null()))
        || tool_count > 4096
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    for k in 0..tool_count {
        let (data, length) = unsafe { (*tool_data.add(k), *tool_lengths.add(k)) };
        if length == 0 || length > crate::MAX_BUFFER_BYTES {
            return crate::ERROR_LIMIT_EXCEEDED;
        }
        if !crate::span_metadata_is_valid(data, length) {
            return crate::ERROR_INVALID_ARGUMENT;
        }
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut required = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_split_face(
                face,
                face_length,
                tool_data,
                tool_lengths,
                tool_count,
                output,
                capacity,
                &mut required,
            )
        };
        if status == 0 || status == 1 {
            if required > crate::MAX_BUFFER_BYTES {
                crate::ERROR_LIMIT_EXCEEDED
            } else {
                required as i64
            }
        } else {
            crate::adapter_error(status)
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {

    #[test]
    fn infinite_plane_is_exact_and_refuses_non_planar_operands() {
        use crate::recipe::replay_recipe;
        let square = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[4,0,0],[4,3,0],[0,3,0],[0,0,0]]}]]}"#;
        let ok = format!(r#"{{"kind":"infinite_plane","a":{square}}}"#);
        let plane = replay_recipe(ok.as_bytes(), 0).expect("a planar face has an infinite plane");
        // The UNBOUNDED plane: its exact BinTools bytes differ from the trimmed square's.
        let trimmed = replay_recipe(square.as_bytes(), 0).unwrap();
        assert_ne!(plane, trimmed);
        for (json, needle) in [
            // a cylinder wall is one face, but not planar
            (
                r#"{"kind":"infinite_plane","a":{"kind":"extrusion","profile":{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":3},"dir":[0,0,5],"solid":false}}"#,
                "not one planar face",
            ),
            // a box is six planar faces, not ONE
            (
                r#"{"kind":"infinite_plane","a":{"kind":"box","dx":1,"dy":1,"dz":1}}"#,
                "not one planar face",
            ),
            (r#"{"kind":"infinite_plane"}"#, "'a'"),
        ] {
            let r = replay_recipe(json.as_bytes(), 0).expect_err(json);
            assert!(r.detail.contains(needle), "{json}: {}", r.detail);
        }
    }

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

    fn section(json: &str, capacity: usize) -> (i64, Vec<f64>, u64, String) {
        let mut points = vec![0.0; 3 * capacity.max(1)];
        let mut edges = 0u64;
        let mut detail = vec![0u8; 256];
        let n = unsafe {
            super::narwhal_geometry_core_curve_section_v1(
                json.as_ptr(),
                json.len(),
                points.as_mut_ptr(),
                capacity,
                &mut edges,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        let end = detail.iter().position(|&b| b == 0).unwrap_or(detail.len());
        (
            n,
            points,
            edges,
            String::from_utf8_lossy(&detail[..end]).into(),
        )
    }

    #[test]
    fn curve_section_crosses_trimmed_faces_exactly() {
        // A 2x2x2 box; a vertical line through x=y=1 crosses the bottom and top faces.
        let through = r#"{"shape":{"kind":"box","dx":2,"dy":2,"dz":2},
            "profile":{"ctype":"line","a":[1,1,-1],"b":[1,1,3]}}"#;
        let (n, points, edges, _) = section(through, 0);
        assert_eq!((n, edges), (2, 0));
        let (n, points2, _, _) = section(through, 2);
        assert_eq!(n, 2);
        assert_eq!(points[..3], [0.0; 3]);
        let mut z: Vec<f64> = vec![points2[2], points2[5]];
        z.sort_by(f64::total_cmp);
        assert_eq!((points2[0], points2[1]), (1.0, 1.0));
        assert!(
            (z[0] - 0.0).abs() < 1e-12 && (z[1] - 2.0).abs() < 1e-12,
            "{points2:?}"
        );
        // Outside the trims (x = 5): no crossing at all.
        let (n, _, edges, _) = section(
            r#"{"shape":{"kind":"box","dx":2,"dy":2,"dz":2},
                "profile":{"ctype":"line","a":[5,1,-1],"b":[5,1,3]}}"#,
            4,
        );
        assert_eq!((n, edges), (0, 0));
        // Lying IN the top face: an overlap edge the caller must not drop.
        let (_, _, edges, _) = section(
            r#"{"shape":{"kind":"box","dx":2,"dy":2,"dz":2},
                "profile":{"ctype":"line","a":[0.5,1,2],"b":[1.5,1,2]}}"#,
            8,
        );
        assert!(edges >= 1);
        let (code, _, _, detail) = section(
            r#"{"shape":{"kind":"box","dx":2,"dy":2,"dz":2},"profile":{"ctype":"spiral"}}"#,
            4,
        );
        assert_eq!(code, crate::recipe::ERROR_RECIPE_REFUSED);
        assert!(detail.contains("no OCCT builder"), "{detail}");
        // Through two box corners, where three faces meet: each corner once, not per face.
        let (n, corners, _, _) = section(
            r#"{"shape":{"kind":"box","dx":2,"dy":2,"dz":2},
                "profile":{"ctype":"line","a":[-1,-1,-1],"b":[3,3,3]}}"#,
            8,
        );
        assert_eq!(n, 2, "{corners:?}");
        // A polyline whose corner touches the bottom face: both of its segments meet the
        // face at that one corner, which must be reported once.
        let (n, touch, edges, _) = section(
            r#"{"shape":{"kind":"box","dx":2,"dy":2,"dz":2},
                "profile":{"ctype":"polyline","points":[[1,1,-1],[1,1,0],[1.5,1,-1]]}}"#,
            8,
        );
        assert_eq!((n, edges), (1, 0), "{touch:?}");
    }

    #[test]
    fn split_face_transport_refusals() {
        let junk = [7u8; 16];
        let call = |face: &[u8], tools: &[&[u8]]| unsafe {
            let data: Vec<*const u8> = tools.iter().map(|t| t.as_ptr()).collect();
            let lengths: Vec<usize> = tools.iter().map(|t| t.len()).collect();
            super::narwhal_geometry_core_split_face_v1(
                face.as_ptr(),
                face.len(),
                data.as_ptr(),
                lengths.as_ptr(),
                tools.len(),
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(call(&junk, &[]), crate::ERROR_MALFORMED_BREP);
        assert_eq!(call(&junk, &[&[]]), crate::ERROR_LIMIT_EXCEEDED);
        assert_eq!(call(&[], &[]), crate::ERROR_LIMIT_EXCEEDED);
    }

    fn rect_loop(x0: f64, y0: f64, x1: f64, y1: f64, z: f64) -> String {
        format!(
            r#"[{{"ctype":"polyline","points":[[{x0},{y0},{z}],[{x1},{y0},{z}],[{x1},{y1},{z}],[{x0},{y1},{z}],[{x0},{y0},{z}]]}}]"#
        )
    }

    fn inspect(bytes: &[u8]) -> crate::NarwhalBrepInspectionV1 {
        let mut out = crate::NarwhalBrepInspectionV1::default();
        let status = unsafe {
            crate::narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut out)
        };
        assert_eq!(status, 0, "inspect_brep failed with {status}");
        out
    }

    #[test]
    fn planar_loop_refusal_maps_every_reason_code() {
        assert!(planar_loop_refusal("planar_face", PLANAR_LOOP_VALID).is_none());
        for (code, needle) in [
            (PLANAR_LOOP_HOLE_CROSSES_OUTER, "crosses the outer boundary"),
            (PLANAR_LOOP_HOLE_TOUCHES_OUTER, "touches the outer boundary"),
            (PLANAR_LOOP_HOLE_OUTSIDE_OUTER, "outside the outer boundary"),
            (PLANAR_LOOP_HOLES_INTERSECT, "two hole boundaries intersect"),
            (PLANAR_LOOP_HOLE_INSIDE_HOLE, "inside another hole"),
            (PLANAR_LOOP_HOLE_NOT_COPLANAR, "not coplanar"),
            (PLANAR_LOOP_INVALID, "could not be validated"),
        ] {
            let r = planar_loop_refusal("planar_face", code).expect("must refuse");
            assert_eq!(r.code, crate::ERROR_POLICY_REFUSED);
            assert!(r.detail.contains(needle), "{code}: {}", r.detail);
        }
    }

    #[test]
    fn drafted_surface_extrusion_meets_the_issue_1219_acceptance_tests() {
        use crate::recipe::replay_recipe;

        fn bbox(bytes: &[u8]) -> [f64; 6] {
            let mut out = [0.0; 6];
            let status = unsafe {
                crate::exact_conversion::narwhal_geometry_core_tight_bbox_v1(
                    bytes.as_ptr(),
                    bytes.len(),
                    0,
                    out.as_mut_ptr(),
                )
            };
            assert_eq!(status, 0, "tight bbox failed with {status}");
            out
        }

        let outer = rect_loop(0.0, 0.0, 10.0, 10.0, 0.0);
        let face = format!(r#"{{"kind":"planar_face","loops":[{outer}]}}"#);
        let h = 10.0;
        let prism = |extra: &str| {
            format!(r#"{{"kind":"prism","a":{face},"dir":[0,0,{h}],"solid":true{extra}}}"#)
        };
        // Capped draft extrusions need the supervised worker contract.
        let replay =
            |json: &str| replay_recipe(json.as_bytes(), crate::recipe::REPLAY_FLAG_SUPERVISED);

        // 1. A square extruded 10 with 0 angle equals a plain extrusion.
        let plain = replay(&prism("")).expect("plain prism replays");
        let zero = replay(&prism(r#","draft":0.0"#)).expect("zero draft replays");
        assert_eq!(plain, zero, "a zero draft must replay as the plain prism");

        // 2. A 5 degree draft grows the top by 10*tan(5 deg) on each side within 1e-9.
        // The kernel's draft sign is ExtrudeCrvTapered's: positive drafts inward.
        let grow = 5.0_f64;
        let g = h * narwhal_detmath::DetMath::dtan(grow.to_radians());
        let grown = replay(&prism(r#","draft":-5.0"#)).expect("outward draft replays");
        let b = bbox(&grown);
        for (got, want) in [
            (b[0], -g),
            (b[1], -g),
            (b[3], 10.0 + g),
            (b[4], 10.0 + g),
            (b[2], 0.0),
            (b[5], h),
        ] {
            assert!(
                (got - want).abs() <= 1e-9,
                "bbox {b:?}: {got} vs {want} (growth {g})"
            );
        }
        let shrunk = replay(&prism(r#","draft":5.0"#)).expect("inward draft replays");
        let sf = inspect(&shrunk);
        let top = 10.0 - 2.0 * g;
        let want_volume = h / 3.0 * (100.0 + top * top + (100.0 * top * top).sqrt());
        assert!(
            (sf.volume - want_volume).abs() <= 1e-9 * want_volume,
            "inward draft volume {} vs {want_volume}",
            sf.volume
        );

        // 3. Result is closed and airtight.
        let facts = inspect(&grown);
        assert_eq!(
            (facts.valid, facts.airtight),
            (1, 1),
            "the drafted solid must be airtight"
        );

        // 4. An angle that collapses the profile is refused.
        let collapse = replay(&prism(r#","draft":80.0"#))
            .expect_err("an 80 degree inward draft consumes the 10x10 profile and must refuse");
        assert!(
            collapse.detail.contains("collapses the profile"),
            "{}",
            collapse.detail
        );

        // A face with a hole is refused rather than drafted from its outer wire only.
        let hole = rect_loop(2.0, 2.0, 4.0, 4.0, 0.0);
        let holed = format!(
            r#"{{"kind":"prism","a":{{"kind":"planar_face","loops":[{outer},{hole}]}},"dir":[0,0,{h}],"solid":true,"draft":-5.0}}"#
        );
        let refusal = replay(&holed).expect_err("a holed face must refuse");
        assert!(
            refusal.detail.contains("without holes"),
            "{}",
            refusal.detail
        );

        // Smooth corners are not built for a surface profile yet.
        let smooth = replay(&prism(r#","draft":-5.0,"corners":"Smooth""#))
            .expect_err("Smooth must refuse by name");
        assert!(
            smooth.detail.contains("Corners=Smooth"),
            "{}",
            smooth.detail
        );
    }

    #[test]
    fn planar_face_and_prism_refuse_invalid_hole_loops() {
        use crate::recipe::replay_recipe;
        let outer = rect_loop(0.0, 0.0, 10.0, 10.0, 0.0);
        let crossing = rect_loop(8.0, 8.0, 12.0, 12.0, 0.0);
        let outside = rect_loop(20.0, 20.0, 22.0, 22.0, 0.0);
        let touching_vertex =
            r#"[{"ctype":"polyline","points":[[5,0,0],[7,2,0],[5,4,0],[3,2,0],[5,0,0]]}]"#;
        let touching_corner = rect_loop(0.0, 0.0, 4.0, 4.0, 0.0);
        let overlap_a = rect_loop(1.0, 1.0, 5.0, 5.0, 0.0);
        let overlap_b = rect_loop(4.0, 4.0, 8.0, 8.0, 0.0);
        let nested_outer_hole = rect_loop(1.0, 1.0, 9.0, 9.0, 0.0);
        let nested_inner_hole = rect_loop(3.0, 3.0, 7.0, 7.0, 0.0);
        let off_plane = rect_loop(2.0, 2.0, 4.0, 4.0, 3.0);

        for (label, loops_json, needle) in [
            (
                "crossing",
                format!("[{outer},{crossing}]"),
                "crosses the outer boundary",
            ),
            (
                "outside",
                format!("[{outer},{outside}]"),
                "outside the outer boundary",
            ),
            (
                "touching_vertex",
                format!("[{outer},{touching_vertex}]"),
                "touches the outer boundary",
            ),
            (
                "touching_corner",
                format!("[{outer},{touching_corner}]"),
                "touches the outer boundary",
            ),
            (
                "overlapping_holes",
                format!("[{outer},{overlap_a},{overlap_b}]"),
                "two hole boundaries intersect",
            ),
            (
                "nested_holes",
                format!("[{outer},{nested_outer_hole},{nested_inner_hole}]"),
                "inside another hole",
            ),
            (
                "off_plane_hole",
                format!("[{outer},{off_plane}]"),
                "not coplanar",
            ),
        ] {
            let face_json = format!(r#"{{"kind":"planar_face","loops":{loops_json}}}"#);
            let r = replay_recipe(face_json.as_bytes(), 0)
                .expect_err("planar_face with invalid hole loop must refuse");
            assert_eq!(r.code, crate::ERROR_POLICY_REFUSED, "{label}: {}", r.detail);
            assert!(r.detail.contains(needle), "{label}: {}", r.detail);

            let prism_json =
                format!(r#"{{"kind":"prism","a":{face_json},"dir":[0,0,5],"solid":true}}"#);
            let pr = replay_recipe(prism_json.as_bytes(), 0)
                .expect_err("prism with invalid hole loop must refuse");
            assert_eq!(
                pr.code,
                crate::ERROR_POLICY_REFUSED,
                "{label}: {}",
                pr.detail
            );
            assert!(pr.detail.contains(needle), "{label}: {}", pr.detail);
        }
    }

    #[test]
    fn planar_face_and_prism_control_cases_preserve_exact_geometry() {
        use crate::recipe::replay_recipe;
        let outer = rect_loop(0.0, 0.0, 10.0, 10.0, 0.0);
        let hole = rect_loop(2.0, 2.0, 4.0, 4.0, 0.0);
        let h = 5.0;
        let square_prism = format!(
            r#"{{"kind":"prism","a":{{"kind":"planar_face","loops":[{outer},{hole}]}},"dir":[0,0,{h}],"solid":true}}"#
        );
        let square_bytes =
            replay_recipe(square_prism.as_bytes(), 0).expect("valid square hole prism replays");
        let sq = inspect(&square_bytes);
        assert_eq!(
            (sq.valid, sq.airtight, sq.plane_faces, sq.face_count),
            (1, 1, 10, 10)
        );
        let expected_sq_vol = (100.0 - 4.0) * h;
        assert!(
            (sq.volume - expected_sq_vol).abs() <= 1e-9 * expected_sq_vol,
            "volume {} vs {expected_sq_vol}",
            sq.volume
        );

        let r = 2.0_f64;
        let circle_hole =
            format!(r#"[{{"ctype":"circle","center":[5,5,0],"normal":[0,0,1],"radius":{r}}}]"#);
        let circle_prism = format!(
            r#"{{"kind":"prism","a":{{"kind":"planar_face","loops":[{outer},{circle_hole}]}},"dir":[0,0,{h}],"solid":true}}"#
        );
        let circle_bytes =
            replay_recipe(circle_prism.as_bytes(), 0).expect("valid circle hole prism replays");
        let circ = inspect(&circle_bytes);
        assert_eq!(
            (
                circ.valid,
                circ.airtight,
                circ.plane_faces,
                circ.cylinder_faces
            ),
            (1, 1, 6, 1)
        );
        let expected_circ_vol = (100.0 - std::f64::consts::PI * r * r) * h;
        assert!(
            (circ.volume - expected_circ_vol).abs() <= 1e-9 * expected_circ_vol,
            "volume {} vs {expected_circ_vol}",
            circ.volume
        );

        let hole_a = rect_loop(1.0, 1.0, 3.0, 3.0, 0.0);
        let hole_b = rect_loop(6.0, 6.0, 8.0, 8.0, 0.0);
        let two_hole_prism = format!(
            r#"{{"kind":"prism","a":{{"kind":"planar_face","loops":[{outer},{hole_a},{hole_b}]}},"dir":[0,0,{h}],"solid":true}}"#
        );
        let two_bytes =
            replay_recipe(two_hole_prism.as_bytes(), 0).expect("two disjoint holes replay");
        let two = inspect(&two_bytes);
        assert_eq!((two.valid, two.airtight, two.plane_faces), (1, 1, 14));
        let expected_two_vol = (100.0 - 4.0 - 4.0) * h;
        assert!(
            (two.volume - expected_two_vol).abs() <= 1e-9 * expected_two_vol,
            "volume {} vs {expected_two_vol}",
            two.volume
        );
    }

    #[test]
    fn extrude_to_point_replays_cone_pyramid_cut_and_coplanar_refusal() {
        use crate::recipe::{replay_recipe, ERROR_RECIPE_REFUSED};

        let inspect = |bytes: &[u8]| {
            let mut report = crate::NarwhalBrepInspectionV1::default();
            assert_eq!(
                unsafe {
                    crate::narwhal_geometry_core_inspect_brep(
                        bytes.as_ptr(),
                        bytes.len(),
                        &mut report,
                    )
                },
                0
            );
            report
        };

        let cone_json = r#"{"kind":"extrude_to_point","profile":{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":1},"apex":[0,0,2],"solid":true}"#;
        let cone_bytes =
            replay_recipe(cone_json.as_bytes(), 0).expect("right circular cone replays");
        let cone = inspect(&cone_bytes);
        assert_eq!((cone.valid, cone.airtight), (1, 1), "{cone:?}");
        assert_eq!(
            (cone.face_count, cone.cone_faces, cone.plane_faces),
            (2, 1, 1),
            "{cone:?}"
        );
        let cone_expected = 2.0 * std::f64::consts::PI / 3.0;
        assert!(
            (cone.volume - cone_expected).abs() / cone_expected < 1e-9,
            "cone volume {} != {cone_expected}",
            cone.volume
        );

        let cut_box =
            r#"{"kind":"box","dx":4,"dy":4,"dz":2,"xform":[1,0,0,-2, 0,1,0,-2, 0,0,1,1, 0,0,0,1]}"#;
        let frustum_json =
            format!(r#"{{"kind":"boolean","op":"DIFFERENCE","a":{cone_json},"b":{cut_box}}}"#);
        let frustum_bytes = replay_recipe(frustum_json.as_bytes(), 0)
            .expect("cone minus apex-enclosing box replays");
        let frustum = inspect(&frustum_bytes);
        assert_eq!((frustum.valid, frustum.airtight), (1, 1), "{frustum:?}");
        assert_eq!(
            (frustum.face_count, frustum.cone_faces, frustum.plane_faces),
            (3, 1, 2),
            "{frustum:?}"
        );
        let frustum_expected = 7.0 * std::f64::consts::PI / 12.0;
        assert!(
            (frustum.volume - frustum_expected).abs() / frustum_expected < 1e-9,
            "frustum volume {} != {frustum_expected}",
            frustum.volume
        );

        let pyramid_json = r#"{"kind":"extrude_to_point","profile":{"ctype":"polyline","points":[[0,0,0],[2,0,0],[2,2,0],[0,2,0],[0,0,0]]},"apex":[1,1,3],"solid":true}"#;
        let pyramid_bytes =
            replay_recipe(pyramid_json.as_bytes(), 0).expect("square pyramid replays");
        let pyramid = inspect(&pyramid_bytes);
        assert_eq!((pyramid.valid, pyramid.airtight), (1, 1), "{pyramid:?}");
        assert_eq!(
            (pyramid.face_count, pyramid.plane_faces),
            (5, 5),
            "{pyramid:?}"
        );
        assert!(
            (pyramid.volume - 4.0).abs() / 4.0 < 1e-9,
            "pyramid volume {} != 4.0",
            pyramid.volume
        );

        let coplanar_json = r#"{"kind":"extrude_to_point","profile":{"ctype":"polyline","points":[[0,0,0],[2,0,0],[2,2,0],[0,2,0],[0,0,0]]},"apex":[1,1,0],"solid":true}"#;
        let err = replay_recipe(coplanar_json.as_bytes(), 0).expect_err("coplanar apex refuses");
        assert_eq!(err.code, ERROR_RECIPE_REFUSED, "{}", err.detail);
        assert!(err.detail.contains("plane"), "{}", err.detail);
    }
}

/// `extrude_to_boundary` with `covered`: ExtrudeSrfToBoundary's exact piece (#1842).
#[cfg(test)]
mod covering_boundary_tests {
    use crate::recipe::replay_recipe;

    /// The 2 x 2 square at z 0 from the origin.
    const SQUARE: &str = "[[0,0,0],[2,0,0],[2,2,0],[0,2,0],[0,0,0]]";

    fn face(points: &str) -> String {
        format!(r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline","points":{points}}}]]}}"#)
    }

    /// The plane z = 3 + x / 2 over x and y from `lo` to `hi`.
    fn sloped(lo: f64, hi: f64) -> String {
        let z = |x: f64| 3.0 + x / 2.0;
        let (a, b) = (z(lo), z(hi));
        face(&format!(
            "[[{lo},{lo},{a}],[{hi},{lo},{b}],[{hi},{hi},{b}],[{lo},{hi},{a}],[{lo},{lo},{a}]]"
        ))
    }

    fn run(
        source: &str,
        boundary: &str,
        dir: &str,
        rest: &str,
    ) -> Result<crate::NarwhalBrepInspectionV1, String> {
        let json = format!(
            r#"{{"kind":"extrude_to_boundary","source_kind":"shape","covered":true,"source":{source},"boundary":{boundary},"dir":{dir}{rest}}}"#
        );
        let bytes = replay_recipe(json.as_bytes(), 0).map_err(|e| e.detail)?;
        let mut report = crate::NarwhalBrepInspectionV1::default();
        let status = unsafe {
            crate::narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut report)
        };
        assert_eq!(status, 0);
        Ok(report)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-9 * b.abs().max(1.0)
    }

    #[test]
    fn a_square_up_to_a_sloped_plane_is_an_airtight_solid_of_six_planes() {
        // Above, below (the mean height is 3.5 + 3 then), and a boundary of the very same outline.
        for (z, lo, hi, dir, volume) in [
            (0, -5.0, 5.0, "[0,0,1]", 14.0),
            (0, 0.0, 2.0, "[0,0,7]", 14.0),
            (9, -5.0, 5.0, "[0,0,-1]", 22.0),
        ] {
            let source = face(&SQUARE.replace(",0]", &format!(",{z}]")));
            let r = run(&source, &sloped(lo, hi), dir, "").unwrap();
            assert_eq!(
                (r.valid, r.airtight, r.face_count, r.plane_faces),
                (1, 1, 6, 6),
                "{r:?}"
            );
            assert!(close(r.volume, volume), "{} {volume}", r.volume);
        }
    }

    #[test]
    fn the_direction_need_not_be_the_normal() {
        // Along (1, 0, 1) the height over x is h = 3 + (x + h) / 2, so h = 6 + x.
        let r = run(&face(SQUARE), &sloped(-20.0, 20.0), "[1,0,1]", "").unwrap();
        assert_eq!((r.airtight, r.plane_faces), (1, 6));
        assert!(close(r.volume, 28.0), "{}", r.volume);
    }

    #[test]
    fn without_solid_only_the_walls_stay() {
        let r = run(
            &face(SQUARE),
            &sloped(-5.0, 5.0),
            "[0,0,1]",
            r#","solid":false"#,
        )
        .unwrap();
        assert_eq!(
            (r.valid, r.airtight, r.face_count, r.plane_faces),
            (1, 0, 4, 4),
            "{r:?}"
        );
        let disc = r#"{"kind":"planar_face","loops":[[{"ctype":"circle","center":[1,1,0],"normal":[0,0,1],"radius":1}]]}"#;
        let r = run(disc, &sloped(-5.0, 5.0), "[0,0,1]", r#","solid":false"#).unwrap();
        assert_eq!(
            (r.airtight, r.face_count, r.cylinder_faces),
            (0, 1, 1),
            "{r:?}"
        );
    }

    #[test]
    fn a_hole_and_a_curved_boundary_stay_exact() {
        let holed = r#"{"kind":"planar_face","loops":[[{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":2}],[{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":1}]]}"#;
        let ball = r#"{"kind":"sphere","radius":5,"xform":[1,0,0,0,0,1,0,0,0,0,1,9,0,0,0,1]}"#;
        let r = run(holed, ball, "[0,0,1]", "").unwrap();
        assert_eq!((r.valid, r.airtight, r.face_count), (1, 1, 4), "{r:?}");
        assert_eq!((r.plane_faces, r.cylinder_faces, r.sphere_faces), (1, 2, 1));
        // The height at radius s is 9 - sqrt(25 - s^2).
        let part = |s: f64| (25.0 - s * s) * (25.0 - s * s).sqrt() / 3.0;
        let pi = std::f64::consts::PI;
        let volume = pi * 9.0 * 3.0 - 2.0 * pi * (part(1.0) - part(2.0));
        assert!((r.volume - volume).abs() < 1e-7, "{} {volume}", r.volume);
    }

    #[test]
    fn a_boundary_through_an_edge_gives_the_wedge() {
        // z = x meets the square along x = 0.
        let plane = face("[[-5,-5,-5],[5,-5,5],[5,5,5],[-5,5,-5],[-5,-5,-5]]");
        let r = run(&face(SQUARE), &plane, "[0,0,1]", "").unwrap();
        assert_eq!(
            (r.valid, r.airtight, r.face_count, r.plane_faces),
            (1, 1, 5, 5),
            "{r:?}"
        );
        assert!(close(r.volume, 4.0), "{}", r.volume);
    }

    #[test]
    fn what_does_not_cover_the_extrusion_is_refused_by_name() {
        let square = face(SQUARE);
        let box_at = |x: f64, z: f64, dx: f64, dz: f64| {
            format!(
                r#"{{"kind":"box","dx":{dx},"dy":9,"dz":{dz},"xform":[1,0,0,{x},0,1,0,-3,0,0,1,{z},0,0,0,1]}}"#
            )
        };
        let small = r#"{"kind":"sphere","radius":0.5,"xform":[1,0,0,1,0,1,0,1,0,0,1,4,0,0,0,1]}"#;
        let flat = face("[[-3,-3,2],[9,-3,2],[9,9,2],[-3,9,2],[-3,-3,2]]");
        // A sheet that starts inside the extrusion at height 1, leaves it, and covers it above.
        let hanging = r#"{"kind":"extrusion","solid":false,"dir":[0,12,0],"profile":{"ctype":"polyline","points":[[1,-3,1],[9,-3,1],[9,-3,2],[-3,-3,2]]}}"#;
        // A profile that runs over the square, back, and over it again.
        let fold = r#"{"kind":"extrusion","solid":false,"dir":[0,12,0],"profile":{"ctype":"polyline","points":[[-3,-3,4],[1.5,-3,4],[0.5,-3,3],[9,-3,3]]}}"#;
        for (boundary, dir, why) in [
            (
                sloped(5.0, 9.0),
                "[0,0,1]",
                "does not fully cover the extrusion",
            ),
            (
                sloped(1.0, 9.0),
                "[0,0,1]",
                "does not fully cover the extrusion",
            ),
            (
                box_at(1.0, 3.0, 9.0, 1.0),
                "[0,0,1]",
                "does not fully cover the extrusion",
            ),
            (
                small.into(),
                "[0,0,1]",
                "does not fully cover the extrusion",
            ),
            (
                sloped(-5.0, 5.0),
                "[0,0,-1]",
                "is not reached in this direction",
            ),
            (
                square.clone(),
                "[0,0,1]",
                "is not reached in this direction",
            ),
            (
                box_at(1.0, -1.0, 9.0, 4.0),
                "[0,0,1]",
                "cuts the surface itself",
            ),
            (hanging.into(), "[0,0,1]", "ends inside the extrusion"),
            (fold.into(), "[0,0,1]", "folds back over the extrusion"),
            (
                flat.clone(),
                "[1,0,0]",
                "cannot be extruded in this direction",
            ),
        ] {
            for solid in ["", r#","solid":false"#] {
                let e = run(&square, &boundary, dir, solid).unwrap_err();
                assert!(e.contains(why), "{why}: {e}");
            }
        }
        let cube = box_at(0.0, 0.0, 1.0, 1.0);
        let e = run(&cube, &flat, "[0,0,1]", "").unwrap_err();
        assert!(e.contains("must have exactly one face"), "{e}");
        let e = run(&square, &flat, "[0,0,1]", r#","split_at_tangents":true"#).unwrap_err();
        assert!(e.contains("without split_at_tangents"), "{e}");
    }

    /// `covered` with a curve: ExtrudeCrv's ToBoundary.
    fn walls(
        profile: &str,
        boundary: &str,
        dir: &str,
    ) -> Result<(crate::NarwhalBrepInspectionV1, f64), String> {
        let curve = r#"{"kind":"extrude_to_boundary","covered":true,"solid":false,"source":"#;
        let json = format!(r#"{curve}{profile},"boundary":{boundary},"dir":{dir}}}"#);
        let bytes = replay_recipe(json.as_bytes(), 0).map_err(|e| e.detail)?;
        let mut report = crate::NarwhalBrepInspectionV1::default();
        let status = unsafe {
            crate::narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut report)
        };
        assert_eq!(status, 0);
        let mut area = [0.0; 5];
        let status = unsafe {
            crate::narwhal_geometry_core_surface_properties_v1(
                bytes.as_ptr(),
                bytes.len(),
                1e-9,
                area.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        Ok((report, area[0]))
    }

    fn polyline(points: &str) -> String {
        format!(r#"{{"ctype":"polyline","points":{points}}}"#)
    }

    #[test]
    fn a_curve_up_to_a_sloped_plane_gives_its_exact_walls() {
        let slope = sloped(-5.0, 5.0);
        // An open corner, its closed square, and a half circle of radius 2.
        let half = r#"{"ctype":"arc","center":[0,0,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":2,"start":0,"end":3.141592653589793}"#;
        let pi = std::f64::consts::PI;
        for (profile, area, planes, cylinders) in [
            (polyline("[[0,0,0],[2,0,0],[2,2,0]]"), 7.0 + 8.0, 2, 0),
            (polyline(SQUARE), 28.0, 4, 0),
            (half.to_string(), 6.0 * pi, 0, 1),
        ] {
            let (r, got) = walls(&profile, &slope, "[0,0,1]").unwrap();
            assert_eq!((r.valid, r.airtight), (1, 0), "{r:?}");
            assert_eq!((r.plane_faces, r.cylinder_faces), (planes, cylinders));
            assert_eq!(r.face_count, planes + cylinders);
            assert!((got - area).abs() < 1e-7, "{got} {area}");
        }
        // Down from above, a boundary that touches the end of the line, and a solid one.
        let line = polyline("[[0,1,9],[2,1,9]]");
        let (_, got) = walls(&line, &slope, "[0,0,-3]").unwrap();
        assert!(close(got, 11.0), "{got}");
        let plane = face("[[-5,-5,-5],[5,-5,5],[5,5,5],[-5,5,-5],[-5,-5,-5]]");
        let low = polyline("[[0,1,0],[2,1,0]]");
        let (_, got) = walls(&low, &plane, "[0,0,1]").unwrap();
        assert!(close(got, 2.0), "{got}");
        let slab = r#"{"kind":"box","dx":20,"dy":20,"dz":3,"xform":[1,0,0,-9,0,1,0,-9,0,0,1,1.5,0,0,0,1]}"#;
        let (_, got) = walls(&low, slab, "[0,0,1]").unwrap();
        assert!(close(got, 3.0), "{got}");
    }

    #[test]
    fn a_boundary_that_does_not_end_the_walls_of_a_curve_is_refused_by_name() {
        let corner = polyline("[[0,0,0],[2,0,0],[2,2,0]]");
        let sheet = |points: &str| {
            format!(
                r#"{{"kind":"extrusion","solid":false,"dir":[0,12,0],"profile":{{"ctype":"polyline","points":{points}}}}}"#
            )
        };
        for (boundary, dir, why) in [
            (
                sloped(5.0, 9.0),
                "[0,0,1]",
                "does not fully cover the extrusion",
            ),
            // It ends the first wall half way, or only the second one.
            (
                sloped(1.0, 9.0),
                "[0,0,1]",
                "does not fully cover the extrusion",
            ),
            (
                sheet("[[1.5,-3,3],[9,-3,3]]"),
                "[0,0,1]",
                "does not fully cover the extrusion",
            ),
            (
                sloped(-5.0, 5.0),
                "[0,0,-1]",
                "is not reached in this direction",
            ),
            (
                face("[[1,-5,-5],[1,5,-5],[1,5,5],[1,-5,5],[1,-5,-5]]"),
                "[0,0,1]",
                "the boundary cuts the curve itself",
            ),
            (
                sheet("[[1,-3,1],[9,-3,1],[9,-3,2],[-3,-3,2]]"),
                "[0,0,1]",
                "ends inside the extrusion",
            ),
            (
                sheet("[[-3,-3,4],[1.5,-3,4],[0.5,-3,3],[9,-3,3]]"),
                "[0,0,1]",
                "folds back over the extrusion",
            ),
            (
                face("[[9,-5,-5],[9,5,-5],[9,5,5],[9,-5,5],[9,-5,-5]]"),
                "[1,0,0]",
                "the curve cannot be extruded in this direction",
            ),
        ] {
            let e = walls(&corner, &boundary, dir).unwrap_err();
            assert!(e.contains(why), "{why}: {e}");
        }
        let json = format!(
            r#"{{"kind":"extrude_to_boundary","covered":true,"source":{corner},"boundary":{},"dir":[0,0,1]}}"#,
            sloped(-5.0, 5.0)
        );
        let e = replay_recipe(json.as_bytes(), 0).unwrap_err().detail;
        assert!(e.contains(r#"a curve with "solid" false"#), "{e}");
    }
}

#[cfg(test)]
mod shape_section_tests {
    use serde_json::Value;

    /// Both passes of the export: a size probe with no buffer, then the exact buffer.
    fn run(json: &str) -> Result<Vec<Value>, (i64, String)> {
        let mut detail = vec![0u8; 512];
        let probe = unsafe {
            super::narwhal_geometry_core_shape_section_v1(
                json.as_ptr(),
                json.len(),
                std::ptr::null_mut(),
                0,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        if probe < 0 {
            let end = detail.iter().position(|&b| b == 0).unwrap_or(detail.len());
            return Err((probe, String::from_utf8_lossy(&detail[..end]).into()));
        }
        let mut out = vec![0u8; probe as usize];
        let size = unsafe {
            super::narwhal_geometry_core_shape_section_v1(
                json.as_ptr(),
                json.len(),
                out.as_mut_ptr(),
                out.len(),
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert_eq!(
            size, probe,
            "the second pass must need exactly the probed size"
        );
        Ok(serde_json::from_slice::<Vec<Value>>(&out).expect("a JSON list of curves"))
    }

    fn square(corners: [[f64; 3]; 4]) -> String {
        let p: Vec<String> = corners
            .iter()
            .chain(std::iter::once(&corners[0]))
            .map(|c| format!("[{},{},{}]", c[0], c[1], c[2]))
            .collect();
        format!(
            r#"{{"kind":"planar_face","loops":[[{{"ctype":"polyline","points":[{}]}}]]}}"#,
            p.join(",")
        )
    }

    fn tube(center: [f64; 3], axis: [f64; 3], radius: f64, length: f64) -> String {
        format!(
            r#"{{"kind":"extrusion","profile":{{"ctype":"circle","center":[{},{},{}],"normal":[{},{},{}],"radius":{radius}}},"dir":[{},{},{}],"solid":false}}"#,
            center[0],
            center[1],
            center[2],
            axis[0],
            axis[1],
            axis[2],
            axis[0] * length,
            axis[1] * length,
            axis[2] * length
        )
    }

    fn v3(v: &Value) -> [f64; 3] {
        let a = v.as_array().unwrap();
        [
            a[0].as_f64().unwrap(),
            a[1].as_f64().unwrap(),
            a[2].as_f64().unwrap(),
        ]
    }

    fn close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() <= tol)
    }

    /// Rational de Boor on `occt_backend._edge_dict`'s NURBS (end knots dropped).
    fn eval_nurbs(c: &Value, t: f64) -> [f64; 3] {
        let p = c["degree"].as_u64().unwrap() as usize;
        let poles: Vec<[f64; 3]> = c["poles"].as_array().unwrap().iter().map(v3).collect();
        let w: Vec<f64> = c["weights"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect();
        let inner: Vec<f64> = c["knots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect();
        let mut u = vec![inner[0]];
        u.extend(&inner);
        u.push(*inner.last().unwrap());
        assert_eq!(u.len(), poles.len() + p + 1, "clamped knot vector");
        let n = poles.len();
        let k = (p..n).rev().find(|&i| u[i] <= t).unwrap_or(p).min(n - 1);
        let mut d: Vec<[f64; 4]> = (0..=p)
            .map(|j| {
                let q = poles[j + k - p];
                let wj = w[j + k - p];
                [q[0] * wj, q[1] * wj, q[2] * wj, wj]
            })
            .collect();
        for r in 1..=p {
            for j in (r..=p).rev() {
                let i = j + k - p;
                let den = u[i + p - r + 1] - u[i];
                let a = if den == 0.0 { 0.0 } else { (t - u[i]) / den };
                let prev = d[j - 1];
                for (m, v) in d[j].iter_mut().enumerate() {
                    *v = (1.0 - a) * prev[m] + a * *v;
                }
            }
        }
        [d[p][0] / d[p][3], d[p][1] / d[p][3], d[p][2] / d[p][3]]
    }

    #[test]
    fn plane_by_plane_is_one_exact_line() {
        let floor = square([
            [-5.0, -5.0, 0.0],
            [5.0, -5.0, 0.0],
            [5.0, 5.0, 0.0],
            [-5.0, 5.0, 0.0],
        ]);
        let wall = square([
            [0.0, -5.0, -5.0],
            [0.0, 5.0, -5.0],
            [0.0, 5.0, 5.0],
            [0.0, -5.0, 5.0],
        ]);
        let curves = run(&format!(r#"{{"a":{floor},"b":{wall}}}"#)).unwrap();
        assert_eq!(curves.len(), 1, "{curves:?}");
        assert_eq!(curves[0]["ctype"], "line");
        let (a, b) = (v3(&curves[0]["a"]), v3(&curves[0]["b"]));
        let (lo, hi) = ([0.0, -5.0, 0.0], [0.0, 5.0, 0.0]);
        assert!(
            (close(a, lo, 1e-9) && close(b, hi, 1e-9))
                || (close(a, hi, 1e-9) && close(b, lo, 1e-9)),
            "{a:?} {b:?}"
        );
    }

    #[test]
    fn cylinder_by_plane_is_an_exact_circle() {
        let wall = tube([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], 3.0, 10.0);
        let cut = square([
            [-10.0, -10.0, 5.0],
            [10.0, -10.0, 5.0],
            [10.0, 10.0, 5.0],
            [-10.0, 10.0, 5.0],
        ]);
        let curves = run(&format!(r#"{{"a":{wall},"b":{cut}}}"#)).unwrap();
        assert!(!curves.is_empty());
        let mut span = 0.0;
        for c in &curves {
            assert_eq!(c["ctype"], "arc", "a circle stays a circle: {c}");
            assert!((c["radius"].as_f64().unwrap() - 3.0).abs() <= 1e-9, "{c}");
            assert!(close(v3(&c["center"]), [0.0, 0.0, 5.0], 1e-9), "{c}");
            let n = v3(&c["normal"]);
            assert!(
                close([n[0].abs(), n[1].abs(), n[2].abs()], [0.0, 0.0, 1.0], 1e-12),
                "{c}"
            );
            span += (c["end"].as_f64().unwrap() - c["start"].as_f64().unwrap()).abs();
        }
        assert!(
            (span - 2.0 * std::f64::consts::PI).abs() <= 1e-9,
            "full turn, got {span}"
        );
    }

    #[test]
    fn perpendicular_cylinders_are_exact_high_order_splines_on_both_walls() {
        // r=3 along z and r=2 along x: two closed loops, x = +-sqrt(9 - y^2), y^2 + z^2 = 4.
        let big = tube([0.0, 0.0, -10.0], [0.0, 0.0, 1.0], 3.0, 20.0);
        let small = tube([-10.0, 0.0, 0.0], [1.0, 0.0, 0.0], 2.0, 20.0);
        let curves = run(&format!(r#"{{"a":{big},"b":{small}}}"#)).unwrap();
        assert!(!curves.is_empty());
        let (mut plus, mut minus) = (false, false);
        for c in &curves {
            assert_eq!(c["ctype"], "nurbs", "{c}");
            assert!(c["degree"].as_u64().unwrap() >= 2, "not a polyline: {c}");
            let knots = c["knots"].as_array().unwrap();
            let (t0, t1) = (
                knots[0].as_f64().unwrap(),
                knots.last().unwrap().as_f64().unwrap(),
            );
            for s in 0..=16 {
                let p = eval_nurbs(c, t0 + (t1 - t0) * f64::from(s) / 16.0);
                let on_big = (p[0] * p[0] + p[1] * p[1]).sqrt() - 3.0;
                let on_small = (p[1] * p[1] + p[2] * p[2]).sqrt() - 2.0;
                assert!(
                    on_big.abs() <= 1e-7 && on_small.abs() <= 1e-7,
                    "{p:?} off a wall: {on_big} {on_small}"
                );
                plus |= p[0] > 2.0;
                minus |= p[0] < -2.0;
            }
        }
        assert!(plus && minus, "both loops are returned");
    }

    #[test]
    fn disjoint_shapes_have_no_section_and_bad_input_is_refused_by_name() {
        let far = square([
            [-1.0, -1.0, 100.0],
            [1.0, -1.0, 100.0],
            [1.0, 1.0, 100.0],
            [-1.0, 1.0, 100.0],
        ]);
        let none = run(&format!(
            r#"{{"a":{{"kind":"box","dx":2,"dy":2,"dz":2}},"b":{far}}}"#
        ))
        .unwrap();
        assert!(none.is_empty(), "{none:?}");
        let (code, detail) = run(r#"{"a":{"kind":"box","dx":2,"dy":2,"dz":2}}"#).unwrap_err();
        assert_eq!(code, crate::recipe::ERROR_RECIPE_REFUSED);
        assert!(detail.contains("missing 'b'"), "{detail}");
        let (code, _) = run("[1]").unwrap_err();
        assert_eq!(code, crate::recipe::ERROR_RECIPE_REFUSED);
    }

    #[test]
    fn a_short_buffer_writes_nothing_and_reports_the_size() {
        let floor = square([
            [-5.0, -5.0, 0.0],
            [5.0, -5.0, 0.0],
            [5.0, 5.0, 0.0],
            [-5.0, 5.0, 0.0],
        ]);
        let wall = square([
            [0.0, -5.0, -5.0],
            [0.0, 5.0, -5.0],
            [0.0, 5.0, 5.0],
            [0.0, -5.0, 5.0],
        ]);
        let json = format!(r#"{{"a":{floor},"b":{wall}}}"#);
        let mut out = vec![0xAAu8; 8];
        let mut detail = vec![0u8; 64];
        let need = unsafe {
            super::narwhal_geometry_core_shape_section_v1(
                json.as_ptr(),
                json.len(),
                out.as_mut_ptr(),
                out.len(),
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert!(need > 8);
        assert!(out.iter().all(|&b| b == 0xAA));
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;

    /// (degree of each edge) of the wire built for `json`, in unique-edge order.
    fn edges(json: &str, joined: bool) -> Vec<u64> {
        let bytes = wire_bytes(json.as_bytes(), joined).expect("builds");
        let n = unsafe {
            crate::exact_conversion::narwhal_geometry_core_edge_curves_v1(
                bytes.as_ptr(),
                bytes.len(),
                std::ptr::null_mut(),
                0,
            )
        };
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        unsafe {
            crate::exact_conversion::narwhal_geometry_core_edge_curves_v1(
                bytes.as_ptr(),
                bytes.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        let records: Vec<Value> = serde_json::from_slice(&out).unwrap();
        records
            .iter()
            .map(|r| r["degree"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn profiles_build_the_exact_wires_the_python_built() {
        // A circle is one exact conic edge (degree 2 as NURBS), never a polygon.
        let circle = r#"{"ctype":"circle","center":[1,2,3],"normal":[0,0,1],"radius":5}"#;
        assert_eq!(edges(circle, false), [2]);
        // A closed polyline repeats its first point; OCCT closes it: 3 edges, not 4.
        let tri = r#"{"ctype":"polyline","points":[[0,0,0],[1,0,0],[1,1,0],[0,0,0]]}"#;
        assert_eq!(edges(tri, false), [1, 1, 1]);
        // extrusion_kinks 1 splits a degree-1 corner into two exact pieces.
        let kinked = r#"{"ctype":"nurbs","degree":1,"poles":[[0,0,0],[1,0,0],[1,1,0]],"knots":[0,1,2],"extrusion_kinks":1}"#;
        assert_eq!(edges(kinked, false), [1, 1]);
        let plain =
            r#"{"ctype":"nurbs","degree":1,"poles":[[0,0,0],[1,0,0],[1,1,0]],"knots":[0,1,2]}"#;
        assert_eq!(edges(plain, false), [1]);
        let poly = r#"{"ctype":"polycurve","segments":[{"ctype":"line","a":[0,0,0],"b":[1,0,0]},{"ctype":"arc","center":[1,1,0],"normal":[0,0,1],"xaxis":[0,-1,0],"radius":1,"start":0,"end":1.5707963267948966}]}"#;
        assert_eq!(edges(poly, false), [1, 2]);
        let joined = r#"[{"ctype":"line","a":[0,0,0],"b":[1,0,0]},{"ctype":"line","a":[1,0,0],"b":[1,1,0]}]"#;
        assert_eq!(edges(joined, true), [1, 1]);
        let refused = wire_bytes(br#"{"ctype":"spiral"}"#, false).unwrap_err();
        assert!(
            refused.detail.contains("no OCCT builder"),
            "{}",
            refused.detail
        );
        let detail = &mut [0u8; 64];
        let n = unsafe {
            narwhal_geometry_core_wire_from_curve_v1(
                circle.as_ptr(),
                circle.len(),
                2,
                std::ptr::null_mut(),
                0,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert_eq!(n, crate::ERROR_INVALID_ARGUMENT);
    }
}
