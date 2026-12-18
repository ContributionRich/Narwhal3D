//! Native recipe replay of the swept and surface kinds: pipe (incl. tapered), sweep1,
//! edge_surface, shell, thick_surface, polyhedron and split_piece. Mirrors
//! retired Python `occt_backend.make_pipe` / `make_pipe_tapered` / `make_sweep1` / `make_edge_surface` /
//! `make_shell` (retired) / `make_thick_surface` (retired) / `make_polyhedron` (retired) / `split_piece`.
//! Rust parses and validates; `cpp/recipe_surfaces.inc` executes the OCCT calls.

use crate::recipe::{refuse, Refusal, Replay};
use crate::recipe_profiles::{push_curve, truthy, vec3};
use serde_json::{Map, Value};
use std::ffi::c_void;
use std::ptr;

extern "C" {
    fn narwhal_occt_adapter_replay_pipe(context: *mut c_void, radius: f64) -> i32;
    fn narwhal_occt_adapter_replay_pipe_tapered(
        context: *mut c_void,
        r0: f64,
        r1: f64,
        blend: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_pipe_round_cap(
        context: *mut c_void,
        r0: f64,
        r1: f64,
        blend: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_pipe_flat_cap(
        context: *mut c_void,
        r0: f64,
        r1: f64,
        blend: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_pipe_thick(
        context: *mut c_void,
        ro0: f64,
        ro1: f64,
        ri0: f64,
        ri1: f64,
        blend: u32,
        cap_mode: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_pipe_stations(
        context: *mut c_void,
        params: *const f64,
        radii: *const f64,
        count: usize,
        blend: u32,
        cap_mode: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_sweep1(context: *mut c_void, binormal: *const f64) -> i32;
    fn narwhal_occt_adapter_replay_edge_surface(
        context: *mut c_void,
        count: usize,
        segments: *const u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_shell(
        context: *mut c_void,
        remove: *const i64,
        count: usize,
        thickness: f64,
    ) -> i32;
    fn narwhal_occt_adapter_replay_thick_surface(context: *mut c_void, distance: f64) -> i32;
    fn narwhal_occt_adapter_replay_offset(context: *mut c_void, distance: f64, solid: u32) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_replay_polyhedron(
        context: *mut c_void,
        vertices: *const f64,
        vertex_count: usize,
        face_loops: *const u32,
        face_count: usize,
        loop_sizes: *const u32,
        indices: *const u32,
        open: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_split_report(
        context: *mut c_void,
        curve_count: usize,
        normals: *const f64,
        has_normal: *const u32,
        codes: *mut u8,
    ) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_replay_split_piece(
        context: *mut c_void,
        curve_count: usize,
        normals: *const f64,
        has_normal: *const u32,
        all_pieces: u32,
        area: f64,
        centroid: *const f64,
        centroid_count: usize,
    ) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_replay_split_isocurve_piece(
        context: *mut c_void,
        u_params: *const f64,
        u_count: usize,
        v_params: *const f64,
        v_count: usize,
        shrink: u32,
        all_pieces: u32,
        area: f64,
        centroid: *const f64,
        centroid_count: usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_shrink_top(context: *mut c_void) -> i32;
}

/// `make_pipe_tapered`'s `blend`: Global (straight rail -> exact cone), Local (S law),
/// anything else a linear law without the cone shortcut (`blend == "Global"` is false).
const BLEND_GLOBAL: u32 = 0;
const BLEND_LOCAL: u32 = 1;
const BLEND_OTHER: u32 = 2;

const PIPE_CAP_NONE: u32 = 0;
const PIPE_CAP_FLAT: u32 = 1;
const PIPE_CAP_ROUND: u32 = 2;
const PIPE_STATION_DUP_TOL: f64 = 1e-6;

fn number(value: &Value, what: &str) -> Result<f64, Refusal> {
    value
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| refuse(format!("{what} is not a finite number")))
}

/// Python `int(x)` on a JSON scalar: integers, truncated floats and booleans.
fn integer(value: &Value, what: &str) -> Result<i64, Refusal> {
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => n
            .as_i64()
            .or_else(|| {
                n.as_f64()
                    .filter(|v| v.is_finite() && v.abs() < 9.0e15)
                    .map(|v| v.trunc() as i64)
            })
            .ok_or_else(|| refuse(format!("{what} is not an integer"))),
        _ => Err(refuse(format!("{what} is not an integer"))),
    }
}

fn list<'a>(value: &'a Value, what: &str) -> Result<&'a Vec<Value>, Refusal> {
    value
        .as_array()
        .ok_or_else(|| refuse(format!("{what} must be a list")))
}

fn pipe_cap_mode(value: Option<&Value>) -> Result<Option<u32>, Refusal> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Some(PIPE_CAP_NONE)),
            "flat" => Ok(Some(PIPE_CAP_FLAT)),
            "round" => Ok(Some(PIPE_CAP_ROUND)),
            _ => Err(refuse(format!("unsupported pipe cap mode {s:?}"))),
        },
        Some(other) => Err(refuse(format!("unsupported pipe cap mode {other}"))),
    }
}

fn pipe_blend_mode(value: Option<&Value>) -> u32 {
    // An explicit `"blend": null` is NOT Global: historical saves hold it and the
    // retired Python replayed it as a linear law without the cone shortcut (golden 59).
    match value {
        None => BLEND_GLOBAL,
        Some(Value::String(s)) if s == "Global" => BLEND_GLOBAL,
        Some(Value::String(s)) if s == "Local" => BLEND_LOCAL,
        Some(_) => BLEND_OTHER,
    }
}

fn pipe_stations(value: Option<&Value>) -> Result<Vec<(f64, f64)>, Refusal> {
    let Some(raw) = value else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let items = list(raw, "the pipe stations")?;
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let mut stations = Vec::with_capacity(items.len());
    for item in items {
        let pair = list(item, "a pipe radius station")?;
        if pair.len() != 2 {
            return Err(refuse(
                "each pipe radius station must be a [param, radius] pair",
            ));
        }
        let param = number(&pair[0], "the pipe station parameter")?;
        let radius = number(&pair[1], "the pipe station radius")?;
        if !(0.0..=1.0).contains(&param) {
            return Err(refuse(format!(
                "pipe station parameter must be between 0 and 1 (got {param})"
            )));
        }
        if param <= PIPE_STATION_DUP_TOL || param >= 1.0 - PIPE_STATION_DUP_TOL {
            return Err(refuse(format!(
                "duplicate pipe radius station at rail endpoint ({param})"
            )));
        }
        if radius <= 0.0 {
            return Err(refuse(format!(
                "a pipe station radius must be positive (got {radius})"
            )));
        }
        stations.push((param, radius));
    }
    stations.sort_by(|a, b| a.0.total_cmp(&b.0));
    for pair in stations.windows(2) {
        if (pair[1].0 - pair[0].0).abs() <= PIPE_STATION_DUP_TOL {
            return Err(refuse(format!(
                "duplicate pipe radius station near parameter {}",
                pair[1].0
            )));
        }
    }
    Ok(stations)
}

fn pipe(replay: &Replay, kind: &str, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    let need = |key: &str| {
        recipe.get(key).ok_or_else(|| {
            refuse(format!(
                "the {kind:?} recipe is missing '{key}'; it needs ('rail', 'radius')"
            ))
        })
    };
    let rail = need("rail")?;
    let radius = number(need("radius")?, "the pipe radius")?;
    let end_radius = match recipe.get("end_radius") {
        None | Some(Value::Null) => None,
        Some(v) => Some(number(v, "the pipe end radius")?),
    };
    let inner_radius = match recipe.get("inner_radius") {
        None | Some(Value::Null) => None,
        Some(v) => Some(number(v, "the pipe inner radius")?),
    };
    let inner_end_radius = match recipe.get("inner_end_radius") {
        None | Some(Value::Null) => None,
        Some(v) => Some(number(v, "the pipe inner end radius")?),
    };
    let cap = pipe_cap_mode(recipe.get("cap"))?;
    let blend = pipe_blend_mode(recipe.get("blend"));
    let stations = pipe_stations(recipe.get("stations"))?;

    if inner_radius.is_none() && inner_end_radius.is_some() {
        return Err(refuse(
            "the \"pipe\" recipe's 'inner_end_radius' requires 'inner_radius'",
        ));
    }

    if !stations.is_empty() && inner_radius.is_some() {
        return Err(refuse(
            "Thick pipe with intermediate radius stations is not implemented yet",
        ));
    }

    if let Some(ri0) = inner_radius {
        let ro0 = radius;
        let ro1 = end_radius.unwrap_or(ro0);
        let ri1 = inner_end_radius.unwrap_or(ri0);
        if !(0.0 < ri0 && ri0 < ro0 && 0.0 < ri1 && ri1 < ro1) {
            return Err(refuse(format!(
                "a thick pipe needs 0 < inner < outer at both ends (got start {ri0}/{ro0}, end {ri1}/{ro1})"
            )));
        }
        let cap_mode = cap.unwrap_or(PIPE_CAP_FLAT);
        push_curve(replay, rail)?;
        let status = unsafe {
            narwhal_occt_adapter_replay_pipe_thick(
                replay.context(),
                ro0,
                ro1,
                ri0,
                ri1,
                blend,
                cap_mode,
            )
        };
        return replay.check(status, kind);
    }

    let r1 = end_radius.unwrap_or(radius);
    if radius <= 0.0 || r1 <= 0.0 {
        return Err(refuse(format!(
            "a pipe radius must be positive (got {radius}, {r1})"
        )));
    }

    if !stations.is_empty() {
        let mut params = Vec::with_capacity(stations.len() + 2);
        let mut radii = Vec::with_capacity(stations.len() + 2);
        params.push(0.0);
        radii.push(radius);
        for (p, r) in stations {
            params.push(p);
            radii.push(r);
        }
        params.push(1.0);
        radii.push(r1);
        let cap_mode = cap.unwrap_or(PIPE_CAP_NONE);
        push_curve(replay, rail)?;
        let status = unsafe {
            narwhal_occt_adapter_replay_pipe_stations(
                replay.context(),
                params.as_ptr(),
                radii.as_ptr(),
                params.len(),
                blend,
                cap_mode,
            )
        };
        return replay.check(status, kind);
    }

    if cap == Some(PIPE_CAP_ROUND) {
        push_curve(replay, rail)?;
        let status = unsafe {
            narwhal_occt_adapter_replay_pipe_round_cap(replay.context(), radius, r1, blend)
        };
        return replay.check(status, kind);
    }

    if cap == Some(PIPE_CAP_FLAT) {
        push_curve(replay, rail)?;
        let status = unsafe {
            narwhal_occt_adapter_replay_pipe_flat_cap(replay.context(), radius, r1, blend)
        };
        return replay.check(status, kind);
    }

    match end_radius {
        Some(r1) if (r1 - radius).abs() > 1e-12 => {
            push_curve(replay, rail)?;
            let status = unsafe {
                narwhal_occt_adapter_replay_pipe_tapered(replay.context(), radius, r1, blend)
            };
            replay.check(status, kind)
        }
        _ => {
            push_curve(replay, rail)?;
            let status = unsafe { narwhal_occt_adapter_replay_pipe(replay.context(), radius) };
            replay.check(status, kind)
        }
    }
}

fn polyhedron(replay: &Replay, kind: &str, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    let need = |key: &str| {
        recipe.get(key).ok_or_else(|| {
            refuse(format!(
                "the {kind:?} recipe is missing '{key}'; it needs ('vertices', 'faces')"
            ))
        })
    };
    let vertices = list(need("vertices")?, "polyhedron vertices")?
        .iter()
        .map(|v| vec3(Some(v), "a polyhedron vertex"))
        .collect::<Result<Vec<_>, _>>()?;
    let faces = list(need("faces")?, "polyhedron faces")?;
    if faces.is_empty() {
        return Err(refuse("a polyhedron needs at least one face"));
    }
    let (mut face_loops, mut loop_sizes, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for face in faces {
        let loops = list(face, "a polyhedron face")?;
        if loops.is_empty() {
            return Err(refuse("a polyhedron face has no boundary loop"));
        }
        face_loops.push(loops.len() as u32);
        for boundary in loops {
            let corners = list(boundary, "a polyhedron face loop")?;
            loop_sizes.push(corners.len() as u32);
            for corner in corners {
                let j = integer(corner, "a polyhedron vertex index")?;
                if j < 1 || j > vertices.len() as i64 {
                    return Err(refuse(format!(
                        "polyhedron vertex index {j} out of range 1..{}",
                        vertices.len()
                    )));
                }
                indices.push((j - 1) as u32);
            }
        }
    }
    let flat: Vec<f64> = vertices.iter().flatten().copied().collect();
    let open = u32::from(truthy(recipe.get("open"), false));
    let status = unsafe {
        narwhal_occt_adapter_replay_polyhedron(
            replay.context(),
            flat.as_ptr(),
            vertices.len(),
            face_loops.as_ptr(),
            face_loops.len(),
            loop_sizes.as_ptr(),
            indices.as_ptr(),
            open,
        )
    };
    replay.check(status, kind)
}

pub(crate) fn optional_bool(
    recipe: &Map<String, Value>,
    kind: &str,
    key: &str,
) -> Result<bool, Refusal> {
    match recipe.get(key) {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(false),
        Some(Value::Bool(true)) => Ok(true),
        Some(other) => Err(refuse(format!(
            "the {kind:?} recipe's '{key}' must be true or false (got {other})"
        ))),
    }
}

pub(crate) fn shrink_top(replay: &Replay, kind: &str) -> Result<(), Refusal> {
    let status = unsafe { narwhal_occt_adapter_replay_shrink_top(replay.context()) };
    replay.check(status, kind)
}

fn parse_signature(value: &Value) -> Result<(f64, Vec<f64>), Refusal> {
    let signature = value
        .as_object()
        .ok_or_else(|| refuse("a split piece's signature must be a dict"))?;
    let area = number(
        signature
            .get("area")
            .ok_or_else(|| refuse("a split piece's signature is missing 'area'"))?,
        "the signature area",
    )?;
    let centroid = list(
        signature
            .get("centroid")
            .ok_or_else(|| refuse("a split piece's signature is missing 'centroid'"))?,
        "the signature centroid",
    )?
    .iter()
    .take(3) // Python zip() stops at the shorter of the two centroids.
    .map(|v| number(v, "a signature centroid coordinate"))
    .collect::<Result<Vec<_>, _>>()?;
    Ok((area, centroid))
}

fn split_piece(
    replay: &Replay,
    kind: &str,
    recipe: &Map<String, Value>,
    operand: &mut dyn FnMut(&Value) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let need = |key: &str| {
        recipe.get(key).ok_or_else(|| {
            refuse(format!(
                "the {kind:?} recipe is missing '{key}'; it needs ('a', 'curves', 'signature')"
            ))
        })
    };
    let a = need("a")?;
    let curves = list(need("curves")?, "split curves")?;
    let shrink = optional_bool(recipe, kind, "shrink")?;
    // signature "*": every piece as one compound (the live SplitSrf producer).
    let (all_pieces, area, centroid) = match need("signature")? {
        Value::String(s) if s == "*" => {
            if shrink {
                return Err(refuse(
                    "split_piece with signature \"*\" cannot shrink; shrink each piece",
                ));
            }
            (1u32, 0.0, Vec::new())
        }
        other => {
            let (area, centroid) = parse_signature(other)?;
            (0u32, area, centroid)
        }
    };
    operand(a)?;
    let (normals, has_normal) = push_split_curves(replay, curves)?;
    let status = unsafe {
        narwhal_occt_adapter_replay_split_piece(
            replay.context(),
            curves.len(),
            normals.as_ptr(),
            has_normal.as_ptr(),
            all_pieces,
            area,
            centroid.as_ptr(),
            centroid.len(),
        )
    };
    replay.check(status, kind)?;
    if shrink {
        shrink_top(replay, kind)?;
    }
    Ok(())
}

/// Push each `[curve, normal-or-null]` split curve's wire; returns the flat normals and
/// their presence flags for the adapter.
fn push_split_curves(replay: &Replay, curves: &[Value]) -> Result<(Vec<f64>, Vec<u32>), Refusal> {
    let (mut normals, mut has_normal) = (Vec::new(), Vec::new());
    for entry in curves {
        let pair = entry
            .as_array()
            .filter(|p| p.len() == 2)
            .ok_or_else(|| refuse("each split curve must be a [curve, normal] pair"))?;
        push_curve(replay, &pair[0])?;
        match &pair[1] {
            Value::Null => {
                has_normal.push(0);
                normals.extend([0.0; 3]);
            }
            n => {
                has_normal.push(1);
                normals.extend(vec3(Some(n), "a split curve normal")?);
            }
        }
    }
    Ok((normals, has_normal))
}

/// How each split curve meets the ONE face of `{"a": <recipe>, "curves": [[curve, normal|null],
/// ...]}` (UTF-8 JSON), one code per curve: 0 on the surface (used as is), 1 projected along
/// its plane normal, 2 pulled by closest points, 3 misses the surface. The same C++ builds
/// the cutting tools of `split_piece`, so the report describes the split that is made.
pub fn split_curve_report(json: &[u8]) -> Result<Vec<u8>, Refusal> {
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the split report request is not valid JSON: {e}")))?;
    let request = value
        .as_object()
        .ok_or_else(|| refuse("the split report request must be an object"))?;
    let a = request
        .get("a")
        .ok_or_else(|| refuse("the split report request is missing 'a'"))?;
    let curves = list(
        request
            .get("curves")
            .ok_or_else(|| refuse("the split report request is missing 'curves'"))?,
        "split curves",
    )?;
    let replay = Replay::new(false)?;
    crate::recipe::eval(&replay, a, 0)?;
    let (normals, has_normal) = push_split_curves(&replay, curves)?;
    let mut codes = vec![0u8; curves.len()];
    let status = unsafe {
        narwhal_occt_adapter_replay_split_report(
            replay.context(),
            curves.len(),
            normals.as_ptr(),
            has_normal.as_ptr(),
            codes.as_mut_ptr(),
        )
    };
    replay.check(status, "split report")?;
    Ok(codes)
}

/// [`split_curve_report`] over the C ABI: writes one code per curve into `output` when
/// `capacity` holds them and returns the curve count; negative error + NUL `detail`.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` bytes,
/// `detail` writable for `detail_capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_split_curve_report_v1(
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::recipe::write_detail(detail, detail_capacity, "");
        if input_length == 0
            || !crate::span_metadata_is_valid(input, input_length)
            || !crate::output_metadata_is_valid(output, capacity)
        {
            return crate::ERROR_INVALID_ARGUMENT;
        }
        if input_length > crate::MAX_BUFFER_BYTES {
            return crate::ERROR_LIMIT_EXCEEDED;
        }
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match split_curve_report(json) {
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
            Ok(codes) => {
                if capacity >= codes.len() {
                    unsafe { ptr::copy_nonoverlapping(codes.as_ptr(), output, codes.len()) };
                }
                codes.len() as i64
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

fn split_isocurve_piece(
    replay: &Replay,
    kind: &str,
    recipe: &Map<String, Value>,
    operand: &mut dyn FnMut(&Value) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let need = |key: &str| {
        recipe.get(key).ok_or_else(|| {
            refuse(format!(
                "the {kind:?} recipe is missing '{key}'; it needs ('a', 'u_params', 'v_params', 'signature')"
            ))
        })
    };
    let a = need("a")?;
    let u_params = list(need("u_params")?, "isocurve u_params")?
        .iter()
        .map(|v| number(v, "an isocurve u parameter"))
        .collect::<Result<Vec<_>, _>>()?;
    let v_params = list(need("v_params")?, "isocurve v_params")?
        .iter()
        .map(|v| number(v, "an isocurve v parameter"))
        .collect::<Result<Vec<_>, _>>()?;
    if u_params.is_empty() && v_params.is_empty() {
        return Err(refuse(
            "split_isocurve_piece requires at least one u_param or v_param",
        ));
    }
    let shrink = optional_bool(recipe, kind, "shrink")?;
    let sig_val = need("signature")?;
    let (all_pieces, area, centroid) = match sig_val {
        Value::String(s) if s == "*" => (1u32, 0.0, Vec::new()),
        other => {
            let (area, centroid) = parse_signature(other)?;
            (0u32, area, centroid)
        }
    };
    operand(a)?;
    let status = unsafe {
        narwhal_occt_adapter_replay_split_isocurve_piece(
            replay.context(),
            u_params.as_ptr(),
            u_params.len(),
            v_params.as_ptr(),
            v_params.len(),
            u32::from(shrink),
            all_pieces,
            area,
            centroid.as_ptr(),
            centroid.len(),
        )
    };
    replay.check(status, kind)
}

/// The swept/surface kinds. Returns Ok(false) when `kind` is not one of them. Every
/// refusal names the kind it came from.
pub(crate) fn eval_surface_kind(
    replay: &Replay,
    kind: &str,
    recipe: &Map<String, Value>,
    operand: &mut dyn FnMut(&Value) -> Result<(), Refusal>,
) -> Result<bool, Refusal> {
    eval_kind(replay, kind, recipe, operand).map_err(|r| {
        let name = format!("{kind:?}");
        if r.detail.contains(&name) {
            r
        } else {
            Refusal {
                detail: format!("the {name} recipe was refused: {}", r.detail),
                ..r
            }
        }
    })
}

fn eval_kind(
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
        "pipe" => pipe(replay, kind, recipe)?,
        "sweep1" => {
            let (rail, section) = (need("rail")?, need("section")?);
            let binormal = match recipe.get("binormal") {
                None | Some(Value::Null) => None,
                Some(b) => Some(vec3(Some(b), "binormal")?),
            };
            push_curve(replay, rail)?;
            push_curve(replay, section)?;
            let pointer = binormal.as_ref().map_or(ptr::null(), |b| b.as_ptr());
            let status = unsafe { narwhal_occt_adapter_replay_sweep1(replay.context(), pointer) };
            replay.check(status, kind)?;
        }
        "edge_surface" => {
            let curves = list(need("curves")?, "edge-surface curves")?;
            if !(3..=4).contains(&curves.len()) {
                return Err(refuse(
                    "an edge surface needs 3 or 4 curves in loop order (2 curves are closed with straight segments by the caller)",
                ));
            }
            let mut segments = Vec::with_capacity(curves.len());
            for curve in curves {
                // `_bspline_any`: the whole wire, then (for a joined curve) each segment.
                push_curve(replay, curve)?;
                let mut count = 0u32;
                if curve.get("ctype").and_then(Value::as_str) == Some("polycurve") {
                    for segment in curve
                        .get("segments")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        push_curve(replay, segment)?;
                        count += 1;
                    }
                }
                segments.push(count);
            }
            let status = unsafe {
                narwhal_occt_adapter_replay_edge_surface(
                    replay.context(),
                    curves.len(),
                    segments.as_ptr(),
                )
            };
            replay.check(status, kind)?;
        }
        "shell" => {
            let a = need("a")?;
            let remove = list(need("remove")?, "the shell's removed faces")?;
            let thickness = number(need("thickness")?, "the shell thickness")?;
            if thickness <= 0.0 {
                return Err(refuse("the shell thickness must be positive"));
            }
            let mut indices = remove
                .iter()
                .map(|i| integer(i, "a shell face index"))
                .collect::<Result<Vec<_>, _>>()?;
            indices.sort_unstable();
            indices.dedup();
            if indices.is_empty() {
                return Err(refuse("select at least one face to remove"));
            }
            operand(a)?;
            let status = unsafe {
                narwhal_occt_adapter_replay_shell(
                    replay.context(),
                    indices.as_ptr(),
                    indices.len(),
                    thickness,
                )
            };
            replay.check(status, kind)?;
        }
        "thick_surface" => {
            let a = need("a")?;
            let distance = number(need("distance")?, "the offset distance")?;
            if distance == 0.0 {
                return Err(refuse("the offset distance must not be zero"));
            }
            operand(a)?;
            let status =
                unsafe { narwhal_occt_adapter_replay_thick_surface(replay.context(), distance) };
            replay.check(status, kind)?;
        }
        "offset" => {
            let a = need("a")?;
            let distance = number(need("distance")?, "the offset distance")?;
            if distance == 0.0 {
                return Err(refuse("the offset distance must not be zero"));
            }
            let solid = truthy(recipe.get("solid"), false);
            operand(a)?;
            let status = unsafe {
                narwhal_occt_adapter_replay_offset(replay.context(), distance, u32::from(solid))
            };
            replay.check(status, kind)?;
        }
        "polyhedron" => polyhedron(replay, kind, recipe)?,
        "split_piece" => split_piece(replay, kind, recipe, operand)?,
        "split_isocurve_piece" => split_isocurve_piece(replay, kind, recipe, operand)?,
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_detmath::DetMath;

    #[test]
    fn split_curve_report_names_how_each_curve_meets_the_face() {
        let square = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[4,0,0],[4,3,0],[0,3,0],[0,0,0]]}]]}"#;
        let on = r#"{"ctype":"line","a":[2,0.5,0],"b":[2,2.5,0]}"#;
        let above = r#"{"ctype":"line","a":[1,-1,2],"b":[1,4,2]}"#;
        let far = r#"{"ctype":"line","a":[90,-1,2],"b":[90,4,2]}"#;
        let request = format!(
            r#"{{"a":{square},"curves":[[{on},null],[{above},[0,0,1]],[{above},null],[{far},[0,0,1]]]}}"#
        );
        assert_eq!(
            split_curve_report(request.as_bytes()).unwrap(),
            vec![0, 1, 2, 3]
        );
        // Over the ABI (two-pass), and a refusal names its cause.
        let mut codes = [9u8; 4];
        let mut detail = [0u8; 128];
        let n = unsafe {
            narwhal_geometry_core_split_curve_report_v1(
                request.as_ptr(),
                request.len(),
                codes.as_mut_ptr(),
                codes.len(),
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert_eq!((n, codes), (4, [0, 1, 2, 3]));
        let solid = r#"{"a":{"kind":"box","dx":1,"dy":1,"dz":1},"curves":[]}"#;
        let refused = split_curve_report(solid.as_bytes()).unwrap_err();
        assert_eq!(
            refused.code,
            crate::ERROR_POLICY_REFUSED,
            "{}",
            refused.detail
        );
    }

    #[test]
    fn recipe_floats_parse_exactly_like_python() {
        // cos(15 deg) as Python's json.dumps writes it; serde_json's default fast path
        // rounds it one ULP off, which moved a transformed edge surface (float_roundtrip).
        for text in ["0.9659258262890683", "-0.25881904510252074", "1e-13", "0.1"] {
            let parsed: Value = serde_json::from_str(text).unwrap();
            let exact: f64 = text.parse().unwrap();
            assert_eq!(
                parsed.as_f64().unwrap().to_bits(),
                exact.to_bits(),
                "{text}"
            );
        }
    }

    #[test]
    fn python_int_truncates_and_rejects_text() {
        assert_eq!(integer(&Value::from(3), "i").unwrap(), 3);
        assert_eq!(integer(&Value::from(2.9), "i").unwrap(), 2);
        assert_eq!(integer(&Value::from(-2.9), "i").unwrap(), -2);
        assert_eq!(integer(&Value::Bool(true), "i").unwrap(), 1);
        assert!(integer(&Value::from("3"), "i").is_err());
    }

    #[test]
    fn malformed_surface_recipes_are_refused() {
        use crate::recipe::{replay_recipe, ERROR_RECIPE_REFUSED};
        let circle = r#"{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":3}"#;
        for (json, needle) in [
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":0}}"#),
                "radius must be positive",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":1,"end_radius":-1}}"#),
                "radius must be positive",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":1,"unknown_opt":true}}"#),
                "unsupported key 'unknown_opt'",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":1,"cap":"Square"}}"#),
                "unsupported pipe cap mode",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":1,"inner_radius":1}}"#),
                "0 < inner < outer",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":1,"inner_end_radius":0.5}}"#),
                "requires 'inner_radius'",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":1,"stations":[[0.5,2],[0.5,3]]}}"#),
                "duplicate pipe radius station",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":1,"stations":[[0.0,2]]}}"#),
                "duplicate pipe radius station",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":1,"stations":[[0.5,0]]}}"#),
                "station radius must be positive",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":2,"inner_radius":1,"stations":[[0.5,3]]}}"#),
                "Thick pipe with intermediate radius stations",
            ),
            (r#"{"kind":"pipe","radius":1}"#.into(), "missing 'rail'"),
            (
                format!(r#"{{"kind":"sweep1","rail":{circle},"section":{circle},"binormal":[1,0]}}"#),
                "binormal must be 3 numbers",
            ),
            (
                format!(r#"{{"kind":"edge_surface","curves":[{circle},{circle}]}}"#),
                "3 or 4 curves",
            ),
            (
                r#"{"kind":"shell","a":{"kind":"box","dx":1,"dy":1,"dz":1},"remove":[],"thickness":0.1}"#.into(),
                "at least one face",
            ),
            (
                r#"{"kind":"shell","a":{"kind":"box","dx":1,"dy":1,"dz":1},"remove":[1],"thickness":0}"#.into(),
                "thickness must be positive",
            ),
            (
                r#"{"kind":"thick_surface","a":{"kind":"box","dx":1,"dy":1,"dz":1},"distance":0}"#.into(),
                "must not be zero",
            ),
            (
                r#"{"kind":"offset","a":{"kind":"box","dx":1,"dy":1,"dz":1},"distance":0}"#.into(),
                "must not be zero",
            ),
            (
                r#"{"kind":"offset","distance":1}"#.into(),
                "missing 'a'",
            ),
            (
                r#"{"kind":"polyhedron","vertices":[[0,0,0],[1,0,0],[0,1,0]],"faces":[[[1,2,4]]]}"#.into(),
                "out of range",
            ),
            (
                r#"{"kind":"polyhedron","vertices":[[0,0,0]],"faces":[]}"#.into(),
                "at least one face",
            ),
            (
                r#"{"kind":"split_piece","a":{"kind":"box","dx":1,"dy":1,"dz":1},"curves":[[1]],"signature":{"area":1,"centroid":[0,0,0]}}"#.into(),
                "[curve, normal] pair",
            ),
            (
                r#"{"kind":"split_piece","a":{"kind":"box","dx":1,"dy":1,"dz":1},"curves":[],"signature":{"centroid":[0,0,0]}}"#.into(),
                "missing 'area'",
            ),
            (
                r#"{"kind":"split_piece","a":{"kind":"box","dx":1,"dy":1,"dz":1},"curves":[],"signature":{"area":1,"centroid":[0,0,0]},"shrink":1}"#.into(),
                "must be true or false",
            ),
            (
                r#"{"kind":"split_piece","a":{"kind":"box","dx":1,"dy":1,"dz":1},"curves":[],"signature":"*","shrink":true}"#.into(),
                "cannot shrink",
            ),
            (
                r#"{"kind":"split_piece","a":{"kind":"box","dx":1,"dy":1,"dz":1},"curves":[],"signature":"all"}"#.into(),
                "'signature' must be a dict or \"*\"",
            ),
            (
                r#"{"kind":"split_isocurve_piece","a":{"kind":"box","dx":1,"dy":1,"dz":1},"u_params":[],"v_params":[],"signature":{"area":1,"centroid":[0,0,0]}}"#.into(),
                "at least one u_param or v_param",
            ),
            (
                r#"{"kind":"split_isocurve_piece","a":{"kind":"box","dx":1,"dy":1,"dz":1},"u_params":[2.0],"v_params":[],"signature":42}"#.into(),
                "'signature' must be a dict or \"*\"",
            ),
            (
                r#"{"kind":"split_isocurve_piece","a":{"kind":"box","dx":1,"dy":1,"dz":1},"u_params":[2.0],"v_params":[],"signature":{"area":1,"centroid":[0,0,0]},"shrink":"yes"}"#.into(),
                "must be true or false",
            ),
        ] {
            let r = replay_recipe(json.as_bytes(), 0).expect_err(&json);
            assert_eq!(r.code, ERROR_RECIPE_REFUSED, "{json}");
            assert!(r.detail.contains(needle), "{json}: {}", r.detail);
        }
    }

    /// Inputs the Python kernel rejects with KernelError: native replay must fail too,
    /// naming the kind, and never return a shape.
    #[test]
    fn kernel_rejections_fail_explicitly() {
        use crate::recipe::replay_recipe;
        use crate::ERROR_POLICY_REFUSED;
        let box10 = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;
        let square = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[4,0,0],[4,3,0],[0,3,0],[0,0,0]]}]]}"#;
        let pyramid_v = "[[0,0,0],[6,0,0],[6,6,0],[0,6,0],[3,3,4]]";
        for (kind, json) in [
            // a 6 wall in a 10 cube: OCCT returns the unshelled cube, a silent no-op
            ("shell", format!(r#"{{"kind":"shell","a":{box10},"remove":[6],"thickness":6}}"#)),
            ("shell", format!(r#"{{"kind":"shell","a":{box10},"remove":[1,2,3,4,5,6],"thickness":1}}"#)),
            ("shell", format!(r#"{{"kind":"shell","a":{box10},"remove":[7],"thickness":1}}"#)),
            // a three-point polyline is two edges, not ONE boundary curve
            ("edge_surface", r#"{"kind":"edge_surface","curves":[{"ctype":"polyline","points":[[0,0,0],[1,0,0],[1,1,0]]},{"ctype":"line","a":[1,1,0],"b":[0,1,0]},{"ctype":"line","a":[0,1,0],"b":[0,0,0]}]}"#.into()),
            // the base missing and open=false: the faces do not close into a solid
            ("polyhedron", format!(r#"{{"kind":"polyhedron","vertices":{pyramid_v},"faces":[[[1,2,5]],[[2,3,5]],[[3,4,5]],[[4,1,5]]]}}"#)),
            // all five faces and open=true: they close, so it is not an open shell
            ("polyhedron", format!(r#"{{"kind":"polyhedron","vertices":{pyramid_v},"open":true,"faces":[[[1,4,3,2]],[[1,2,5]],[[2,3,5]],[[3,4,5]],[[4,1,5]]]}}"#)),
            // closed and airtight, but the apex pushed through the far side: only the
            // kernel's self-intersection check refuses it (the old Python did too)
            ("polyhedron", r#"{"kind":"polyhedron","vertices":[[2,0,0],[-2,0,0],[0,2,0],[0,-2,0],[1,0,-3],[0,0,-2]],"faces":[[[1,3,5]],[[3,2,5]],[[2,4,5]],[[4,1,5]],[[3,1,6]],[[2,3,6]],[[4,2,6]],[[1,4,6]]]}"#.into()),
            // a six-face solid is not ONE face
            ("split_piece", format!(r#"{{"kind":"split_piece","a":{box10},"curves":[],"signature":{{"area":100,"centroid":[5,5,0]}}}}"#)),
            // no piece has this signature: never a different piece
            ("split_piece", format!(r#"{{"kind":"split_piece","a":{square},"curves":[[{{"ctype":"line","a":[2,-1,0],"b":[2,4,0]}},null]],"signature":{{"area":5,"centroid":[1,1.5,0]}}}}"#)),
        ] {
            let r = replay_recipe(json.as_bytes(), 0).expect_err(&json);
            assert_eq!(r.code, ERROR_POLICY_REFUSED, "{json}: {}", r.detail);
            assert!(r.detail.contains(&format!("{kind:?}")), "{json}: {}", r.detail);
        }
        // The same split with the true signature (6 x 3 left piece: area 6, centroid (1, 1.5))
        let found = format!(
            r#"{{"kind":"split_piece","a":{square},"curves":[[{{"ctype":"line","a":[2,-1,0],"b":[2,4,0]}},null]],"signature":{{"area":6,"centroid":[1,1.5,0]}}}}"#
        );
        assert!(replay_recipe(found.as_bytes(), 0).is_ok());
        // With shrink=true on split_piece and planar_face
        let found_shrunk = format!(
            r#"{{"kind":"split_piece","a":{square},"curves":[[{{"ctype":"line","a":[2,-1,0],"b":[2,4,0]}},null]],"shrink":true,"signature":{{"area":6,"centroid":[1,1.5,0]}}}}"#
        );
        assert!(replay_recipe(found_shrunk.as_bytes(), 0).is_ok());
        // Isocurve split: constant v=1.0 (Direction=U). MEASURED: the plane OCCT fits to the
        // [0,4]x[0,3] square is centred on it (UV bounds [-2,2]x[-1.5,1.5]), so v=1.0 is
        // y=2.5: bottom area 10, centroid (2, 1.25, 0); top area 2, centroid (2, 2.75, 0).
        let iso_bottom = format!(
            r#"{{"kind":"split_isocurve_piece","a":{square},"u_params":[],"v_params":[1.0],"shrink":true,"signature":{{"area":10,"centroid":[2,1.25,0]}}}}"#
        );
        assert!(replay_recipe(iso_bottom.as_bytes(), 0).is_ok());
        // The y=1 piece the old expectation named does not exist: refused, never another piece.
        let iso_wrong = format!(
            r#"{{"kind":"split_isocurve_piece","a":{square},"u_params":[],"v_params":[1.0],"signature":{{"area":4,"centroid":[2,0.5,0]}}}}"#
        );
        assert_eq!(
            replay_recipe(iso_wrong.as_bytes(), 0).unwrap_err().code,
            ERROR_POLICY_REFUSED
        );
        let iso_all = format!(
            r#"{{"kind":"split_isocurve_piece","a":{square},"u_params":[],"v_params":[1.0],"shrink":true,"signature":"*"}}"#
        );
        assert!(replay_recipe(iso_all.as_bytes(), 0).is_ok());
    }

    #[test]
    fn polyhedron_frustum_solid_open_and_twisted() {
        use crate::recipe::replay_recipe;
        use crate::ERROR_POLICY_REFUSED;
        // Square frustum: base side 2 (area 4), top side 1 (area 1), height 3 (volume 7).
        let verts = "[[1,-1,0],[1,1,0],[-1,1,0],[-1,-1,0],[0.5,-0.5,3],[0.5,0.5,3],[-0.5,0.5,3],[-0.5,-0.5,3]]";
        let solid = format!(
            r#"{{"kind":"polyhedron","vertices":{verts},"faces":[[[4,3,2,1]],[[5,6,7,8]],[[1,2,6,5]],[[2,3,7,6]],[[3,4,8,7]],[[4,1,5,8]]]}}"#
        );
        assert!(replay_recipe(solid.as_bytes(), 0).is_ok());
        let open = format!(
            r#"{{"kind":"polyhedron","vertices":{verts},"open":true,"faces":[[[1,2,6,5]],[[2,3,7,6]],[[3,4,8,7]],[[4,1,5,8]]]}}"#
        );
        assert!(replay_recipe(open.as_bytes(), 0).is_ok());
        // Top polygon twisted by pi/4: side quads are non-planar and must be refused.
        let twisted_verts = "[[1,-1,0],[1,1,0],[-1,1,0],[-1,-1,0],[0.7071067811865476,0,3],[0,0.7071067811865476,3],[-0.7071067811865476,0,3],[0,-0.7071067811865476,3]]";
        let twisted = format!(
            r#"{{"kind":"polyhedron","vertices":{twisted_verts},"faces":[[[4,3,2,1]],[[5,6,7,8]],[[1,2,6,5]],[[2,3,7,6]],[[3,4,8,7]],[[4,1,5,8]]]}}"#
        );
        let err = replay_recipe(twisted.as_bytes(), 0).expect_err("twisted frustum must refuse");
        assert_eq!(err.code, ERROR_POLICY_REFUSED);
    }

    #[test]
    fn pipe_variable_radius_stations_respect_arc_length_and_blends() {
        use crate::recipe::replay_recipe;
        use crate::recipe_profiles::narwhal_geometry_core_curve_section_v1;
        use crate::{
            narwhal_geometry_core_inspect_brep, narwhal_geometry_core_volume_properties_v1,
            NarwhalBrepInspectionV1,
        };

        let measure_radius_at_x5 = |pipe_json: &str| -> f64 {
            let query = format!(
                r#"{{"shape":{pipe_json},"profile":{{"ctype":"line","a":[5,-10,-10],"b":[5,10,10]}}}}"#
            );
            let mut points = [0.0_f64; 12];
            let mut edges = 0_u64;
            let mut detail = [0_u8; 256];
            let n = unsafe {
                narwhal_geometry_core_curve_section_v1(
                    query.as_ptr(),
                    query.len(),
                    points.as_mut_ptr(),
                    4,
                    &mut edges,
                    detail.as_mut_ptr(),
                    detail.len(),
                )
            };
            assert_eq!(n, 2, "expected 2 section hits at x=5 for {pipe_json}");
            let r0 = (points[1].dhypot(points[2])).abs();
            let r1 = (points[4].dhypot(points[5])).abs();
            assert!((r0 - r1).abs() < 1e-3, "asymmetric hit radii {r0} vs {r1}");
            0.5 * (r0 + r1)
        };

        let inspect_and_centroid_x = |pipe_json: &str| -> (NarwhalBrepInspectionV1, [f64; 5]) {
            let brep = replay_recipe(pipe_json.as_bytes(), 0)
                .unwrap_or_else(|e| panic!("pipe replay failed for {pipe_json}: {}", e.detail));
            let mut report = NarwhalBrepInspectionV1::default();
            let status = unsafe {
                narwhal_geometry_core_inspect_brep(brep.as_ptr(), brep.len(), &mut report)
            };
            assert_eq!(status, 0, "inspect_brep failed for {pipe_json}");
            assert_eq!(report.valid, 1, "invalid brep for {pipe_json}");
            assert_eq!(report.airtight, 1, "not airtight for {pipe_json}");
            let mut props = [0.0_f64; 5];
            let vstatus = unsafe {
                narwhal_geometry_core_volume_properties_v1(
                    brep.as_ptr(),
                    brep.len(),
                    1e-9,
                    1,
                    props.as_mut_ptr(),
                )
            };
            assert_eq!(vstatus, 0, "volume_properties failed for {pipe_json}");
            (report, props)
        };

        // 1. Straight 10-unit line: both Global and Local with both end_radius=1.5 and end_radius=1.0
        // (regression for Law_Composite failing on Global+r1=1.0 and Local in OCCT 8.0.1).
        let straight = r#"{"ctype":"line","a":[0,0,0],"b":[10,0,0]}"#;
        for blend in ["Global", "Local"] {
            for end_radius in [1.5_f64, 1.0_f64] {
                let pipe = format!(
                    r#"{{"kind":"pipe","rail":{straight},"radius":1.0,"end_radius":{end_radius},"blend":"{blend}","cap":"Flat","stations":[[0.5,2.0]]}}"#
                );
                let (_, props) = inspect_and_centroid_x(&pipe);
                let mid_r = measure_radius_at_x5(&pipe);
                assert!(
                    (mid_r - 2.0).abs() < 1e-3,
                    "straight {blend} end={end_radius}: mid radius {mid_r} != 2.0"
                );
                if (end_radius - 1.0).abs() < 1e-12 {
                    assert!(
                        (props[1] - 5.0).abs() < 1e-3,
                        "straight symmetric {blend}: centroid_x {} != 5.0",
                        props[1]
                    );
                }
            }
        }

        // 2. Non-uniform cubic NURBS rail along X in [0, 10]:
        // P = [(0,0,0), (0.2,0,0), (0.5,0,0), (10,0,0)], openNURBS knots [0,0,0,1,1,1].
        // Curve parameter u=0.5 is at x=1.5125, whereas 50% arc length is at x=5.0 (u~=0.7818).
        // Without arc-length-to-parameter mapping, the r=3.0 station lands at x=1.5125 instead of x=5.0.
        let nonuniform_nurbs = r#"{"ctype":"nurbs","degree":3,"poles":[[0,0,0],[0.2,0,0],[0.5,0,0],[10,0,0]],"knots":[0,0,0,1,1,1]}"#;
        for blend in ["Global", "Local"] {
            let pipe = format!(
                r#"{{"kind":"pipe","rail":{nonuniform_nurbs},"radius":1.0,"end_radius":1.0,"blend":"{blend}","cap":"Flat","stations":[[0.5,3.0]]}}"#
            );
            let (_, props) = inspect_and_centroid_x(&pipe);
            let mid_r = measure_radius_at_x5(&pipe);
            assert!(
                (mid_r - 3.0).abs() < 1e-2,
                "non-uniform NURBS {blend}: radius at 50% arc length (x=5) is {mid_r}, expected 3.0"
            );
            // Between station knots BRepFill_Sweep interpolates the law in curve parameter u;
            // exact integration over x(u) gives centroid_x ~= 4.4294 (Global) / 4.3331 (Local)
            // vs ~= 2.7 if the station were left unmapped at u=0.5.
            let expected_cx = if blend == "Global" { 4.4294 } else { 4.3331 };
            assert!(
                (props[1] - expected_cx).abs() < 5e-2,
                "non-uniform NURBS {blend}: centroid_x {} != {expected_cx}",
                props[1]
            );
        }

        // 3. Unequal-segment polyline (0,0,0)-(1,0,0)-(10,0,0): lengths 1 and 9, total 10.
        // 50% arc length is x=5.0 (4/9 along the second segment).
        let unequal_poly = r#"{"ctype":"polyline","points":[[0,0,0],[1,0,0],[10,0,0]]}"#;
        for blend in ["Global", "Local"] {
            let pipe = format!(
                r#"{{"kind":"pipe","rail":{unequal_poly},"radius":1.0,"end_radius":1.0,"blend":"{blend}","cap":"Flat","stations":[[0.5,3.0]]}}"#
            );
            let (_, props) = inspect_and_centroid_x(&pipe);
            let mid_r = measure_radius_at_x5(&pipe);
            assert!(
                (mid_r - 3.0).abs() < 1e-2,
                "unequal polyline {blend}: radius at 50% arc length (x=5) is {mid_r}, expected 3.0"
            );
            assert!(
                (props[1] - 5.0).abs() < 5e-2,
                "unequal polyline {blend}: centroid_x {} != 5.0",
                props[1]
            );
        }
    }
}
