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
    fn narwhal_occt_adapter_replay_pipe_thick_stations(
        context: *mut c_void,
        params: *const f64,
        outer: *const f64,
        inner: *const f64,
        count: usize,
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
    fn narwhal_occt_adapter_replay_sweep1(
        context: *mut c_void,
        binormal: *const f64,
        start: *const f64,
        end: *const f64,
    ) -> i32;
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
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_loft_sections(
        context: *mut c_void,
        count: usize,
        info: *mut u64,
        poles: *mut f64,
        pole_capacity: usize,
        knots: *mut f64,
        knot_capacity: usize,
        closed: *mut u8,
    ) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_replay_loft_net(
        context: *mut c_void,
        count: usize,
        degree_u: u32,
        degree_v: u32,
        nu: usize,
        nv: usize,
        poles: *const f64,
        flat_u: *const f64,
        n_flat_u: usize,
        flat_v: *const f64,
        n_flat_v: usize,
        cap: u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_loft_ruled(
        context: *mut c_void,
        count: usize,
        close: u32,
        cap: u32,
        start: *const f64,
        end: *const f64,
    ) -> i32;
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

/// The positions and radii of a pipe's knots: its start, its stations and its end.
fn station_knots(start: f64, stations: &[(f64, f64)], end: f64) -> (Vec<f64>, Vec<f64>) {
    std::iter::once((0.0, start))
        .chain(stations.iter().copied())
        .chain(std::iter::once((1.0, end)))
        .unzip()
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
    let inner_stations = pipe_stations(recipe.get("inner_stations"))?;

    if inner_radius.is_none() && inner_end_radius.is_some() {
        return Err(refuse(
            "the \"pipe\" recipe's 'inner_end_radius' requires 'inner_radius'",
        ));
    }

    // Both walls of a thick pipe are given at every station, and only there.
    let paired = stations.len() == inner_stations.len()
        && stations
            .iter()
            .zip(&inner_stations)
            .all(|(o, i)| (o.0 - i.0).abs() <= f64::EPSILON);
    if (inner_radius.is_some() && !paired) || (inner_radius.is_none() && !inner_stations.is_empty())
    {
        return Err(refuse(
            "a thick pipe's 'stations' and 'inner_stations' must be at the same positions, \
             and only a thick pipe has 'inner_stations'",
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
        if let Some((o, i)) = stations
            .iter()
            .zip(&inner_stations)
            .find(|(o, i)| i.1 >= o.1)
        {
            return Err(refuse(format!(
                "a thick pipe needs inner < outer at every station (got {}/{} at {})",
                i.1, o.1, o.0
            )));
        }
        let cap_mode = cap.unwrap_or(PIPE_CAP_FLAT);
        push_curve(replay, rail)?;
        if !stations.is_empty() {
            let (params, outer) = station_knots(ro0, &stations, ro1);
            let (_, inner) = station_knots(ri0, &inner_stations, ri1);
            let status = unsafe {
                narwhal_occt_adapter_replay_pipe_thick_stations(
                    replay.context(),
                    params.as_ptr(),
                    outer.as_ptr(),
                    inner.as_ptr(),
                    params.len(),
                    blend,
                    cap_mode,
                )
            };
            return replay.check(status, kind);
        }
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
        let (params, radii) = station_knots(radius, &stations, r1);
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

/// The Loft styles, lower-cased, with the `narwhal_pure_core::loft` style codes. `smooth` is
/// the older name of Normal.
const LOFT_STYLES: &[(&str, u8)] = &[
    ("normal", narwhal_pure_core::loft::STYLE_NORMAL),
    ("smooth", narwhal_pure_core::loft::STYLE_NORMAL),
    ("tight", narwhal_pure_core::loft::STYLE_TIGHT),
    ("uniform", narwhal_pure_core::loft::STYLE_UNIFORM),
    ("loose", narwhal_pure_core::loft::STYLE_LOOSE),
    ("straight", narwhal_pure_core::loft::STYLE_STRAIGHT),
];
const LOFT_MAX_SECTIONS: usize = 256;

/// `loft`: a surface (or with `cap`, a solid) through exact section curves.
///
/// * **Straight** -- `BRepOffsetAPI_ThruSections` in ruled mode: exact ruled faces between
///   consecutive sections (OCCT builds a true cylinder or cone between coaxial circles).
/// * **Loose** -- the sections' own control points are the surface's V rows.
/// * **Normal / Tight / Uniform** -- a degree-3 skin that INTERPOLATES every section, with
///   chord, square-root-chord or uniform V parameters (`narwhal_pure_core::interpolate`).
///   OCCT's smooth ThruSections is a least-squares approximation, so it is not used.
///
/// Sections are made compatible by OCCT (`GeomFill_Profiler`: degree elevation and knot
/// insertion, both exact) and used as given -- the producer aligns directions and seams.
/// `closed` wraps back to the first section; `start_point` / `end_point` taper to an apex;
/// `cap` closes planar end sections into an airtight solid. Developable (obsolete) and any
/// other style, mixed open/closed sections and skins through sections with different
/// control-point weights are refused by name.
fn loft(replay: &Replay, kind: &str, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    use narwhal_pure_core::loft as plan;
    let style_name = match recipe.get("style") {
        None | Some(Value::Null) => "normal".to_string(),
        Some(Value::String(s)) => s.to_lowercase(),
        Some(other) => {
            return Err(refuse(format!(
                "the loft style must be a name (got {other})"
            )))
        }
    };
    if style_name == "developable" {
        return Err(refuse(
            "the Developable loft style is obsolete and not implemented; the styles are Normal, Loose, Tight, Straight and Uniform",
        ));
    }
    let style = LOFT_STYLES
        .iter()
        .find(|(name, _)| *name == style_name)
        .map(|(_, code)| *code)
        .ok_or_else(|| {
            refuse(format!(
                "loft style {style_name:?} is not implemented; the styles are Normal, Loose, Tight, Straight and Uniform"
            ))
        })?;
    let curves = list(
        recipe
            .get("curves")
            .ok_or_else(|| refuse(format!("the {kind:?} recipe is missing 'curves'")))?,
        "loft curves",
    )?;
    if curves.len() > LOFT_MAX_SECTIONS {
        return Err(refuse(format!(
            "a loft takes at most {LOFT_MAX_SECTIONS} sections (got {})",
            curves.len()
        )));
    }
    // OURS: two identical neighbouring sections span nothing; a loft through them is
    // degenerate, so it is refused by name rather than built as a zero-area face.
    if curves.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(refuse(
            "the \"loft\" recipe: two neighbouring sections are identical; a loft needs distinct sections",
        ));
    }
    let closed = truthy(recipe.get("closed"), false);
    let cap = truthy(recipe.get("cap"), false);
    let apex = |key: &str| match recipe.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => vec3(Some(v), key).map(Some),
    };
    let (start, end) = (apex("start_point")?, apex("end_point")?);
    let plan_error = |code: i32| refuse(plan::LoftPlanError::new(code).message());
    if curves.is_empty() {
        plan::plan_loft(style, closed, start, end, &[]).map_err(plan_error)?;
    }
    for curve in curves {
        push_curve(replay, curve)?;
    }
    let n = curves.len();
    let ctx = replay.context();
    let mut info = [0u64; 5];
    let mut flags = vec![0u8; n];
    let sections = |info: &mut [u64; 5], poles: &mut [f64], knots: &mut [f64], flags: &mut [u8]| {
        let status = unsafe {
            narwhal_occt_adapter_loft_sections(
                ctx,
                n,
                info.as_mut_ptr(),
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                flags.as_mut_ptr(),
            )
        };
        replay.check(status, kind)
    };
    sections(&mut info, &mut [], &mut [], &mut flags)?;
    let closed_flags: Vec<bool> = flags.iter().map(|&f| f != 0).collect();
    let layout = plan::plan_loft(style, closed, start, end, &closed_flags).map_err(plan_error)?;
    if cap && !closed_flags.iter().all(|&c| c) {
        return Err(refuse(
            "a capped loft needs closed section curves; open sections leave nothing to cap",
        ));
    }
    let flag = |b: bool| u32::from(b);
    if style == plan::STYLE_STRAIGHT {
        let point = |p: &Option<[f64; 3]>| p.as_ref().map_or(ptr::null(), |v| v.as_ptr());
        let status = unsafe {
            narwhal_occt_adapter_replay_loft_ruled(
                ctx,
                n,
                flag(closed),
                flag(cap),
                point(&start),
                point(&end),
            )
        };
        return loft_status(replay, kind, status, cap);
    }
    let (degree_u, width) = (info[0] as u32, info[1] as usize);
    let mut poles = vec![0.0; n * width * 4];
    let mut flat_u = vec![0.0; info[2] as usize];
    sections(&mut info, &mut poles, &mut flat_u, &mut flags)?;
    if info[3] != 1 {
        return Err(refuse("the loft sections could not be read back"));
    }
    let pole = |section: usize, i: usize| {
        let p = &poles[(section * width + i) * 4..][..4];
        [p[0], p[1], p[2], p[3]]
    };
    // One V row per plan tag: a section, or a taper apex carrying its neighbour's weights.
    let row = |tag: i32| -> Vec<[f64; 4]> {
        let (section, at) = match tag {
            plan::TAG_START_POINT => (0, start),
            plan::TAG_END_POINT => (n - 1, end),
            t => (t as usize, None),
        };
        (0..width)
            .map(|i| {
                let p = pole(section, i);
                at.map_or(p, |a| [a[0], a[1], a[2], p[3]])
            })
            .collect()
    };
    let rows: Vec<Vec<[f64; 4]>> = layout.row_tags.iter().map(|&t| row(t)).collect();
    let (net, flat_v, degree_v) = if style == plan::STYLE_LOOSE {
        let mut flat = Vec::with_capacity(layout.knots.len() + 2);
        flat.push(layout.knots[0]);
        flat.extend(&layout.knots);
        flat.push(*layout.knots.last().unwrap_or(&0.0));
        let nv = rows.len();
        let net: Vec<[f64; 4]> = (0..width)
            .flat_map(|i| rows.iter().map(move |r| r[i]))
            .collect();
        debug_assert_eq!(net.len(), width * nv);
        (net, flat, layout.degree_v)
    } else {
        // Interpolation is linear in EUCLIDEAN points, so every section must share one
        // weight pattern (a rational skin cannot pass through differently weighted rows).
        let weights: Vec<f64> = rows[0].iter().map(|p| p[3]).collect();
        if rows
            .iter()
            .any(|r| r.iter().zip(&weights).any(|(p, w)| (p[3] - w).abs() > 1e-9))
        {
            return Err(refuse(
                "a Normal, Tight or Uniform loft interpolates its sections, which needs every section to share one control-point weight pattern; these sections do not (Loose or Straight can loft them)",
            ));
        }
        let k = rows.len();
        let flat_rows: Vec<[f64; 3]> = rows
            .iter()
            .flat_map(|r| r.iter().map(|p| [p[0], p[1], p[2]]))
            .collect();
        let (points, knots, degree) = if closed {
            let (net, knots) = plan::closed_skin(&flat_rows, k, width, style)
                .map_err(|c| refuse(plan::LoftPlanError::new(c).message()))?;
            (net, knots, 3u32)
        } else {
            skin(&flat_rows, k, width, layout.degree_v, style)?
        };
        let nv = points.len() / width;
        let net = points
            .iter()
            .enumerate()
            .map(|(index, p)| [p[0], p[1], p[2], weights[index / nv]])
            .collect();
        (net, knots, degree)
    };
    let nv = net.len() / width;
    let flat_net: Vec<f64> = net.iter().flatten().copied().collect();
    let status = unsafe {
        narwhal_occt_adapter_replay_loft_net(
            ctx,
            n,
            degree_u,
            degree_v,
            width,
            nv,
            flat_net.as_ptr(),
            flat_u.as_ptr(),
            flat_u.len(),
            flat_v.as_ptr(),
            flat_v.len(),
            flag(cap),
        )
    };
    loft_status(replay, kind, status, cap)
}

/// `sweep1_closed_approx` version 1 (Sweep1 `ClosedSweep`, #55): one surface along a closed
/// NURBS rail through two or more sections and on from the last to the first
/// (`narwhal_pure_core::closed_sweep`). `parameters` are the sections' places on the rail.
/// The sections are on the surface; between them it is within `tolerance` of the sweep.
fn closed_sweep(replay: &Replay, kind: &str, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    use narwhal_pure_core::closed_sweep as sweep;
    let need = |key: &str| {
        recipe
            .get(key)
            .ok_or_else(|| refuse(format!("the {kind:?} recipe is missing '{key}'")))
    };
    if need("version")?.as_i64() != Some(1) {
        return Err(refuse("unsupported closed sweep recipe version"));
    }
    let numbers = |value: &Value, what: &str| {
        list(value, what)?
            .iter()
            .map(|v| number(v, what))
            .collect::<Result<Vec<f64>, _>>()
    };
    let rail = need("rail")?;
    let part = |key: &str| {
        rail.get(key)
            .filter(|_| rail["ctype"] == "nurbs")
            .ok_or_else(|| refuse("a closed sweep needs a NURBS rail"))
    };
    let degree = integer(part("degree")?, "the rail's degree")?;
    let knots = numbers(part("knots")?, "the rail's knots")?;
    let weights = numbers(part("weights")?, "the rail's weights")?;
    let poles = list(part("poles")?, "the rail's poles")?;
    if poles.len() != weights.len() {
        return Err(refuse("the rail's poles and weights do not match"));
    }
    let mut cvs = Vec::with_capacity(4 * poles.len());
    for (p, w) in poles.iter().zip(&weights) {
        let p = vec3(Some(p), "a pole of the rail")?;
        cvs.extend([p[0] * w, p[1] * w, p[2] * w, *w]);
    }
    let order = usize::try_from(degree).map_or(0, |d| d.saturating_add(1));
    let curve = narwhal_pure_core::nearest::Nurbs::new(order, &knots, &cvs, true)
        .ok_or_else(|| refuse("the rail is not a valid NURBS curve"))?;
    let sections = list(need("sections")?, "the sections")?;
    let at = numbers(need("parameters")?, "the sections' rail parameters")?;
    let tolerance = number(need("tolerance")?, "the tolerance")?;
    let n = sections.len();
    if !(2..=sweep::MAX_SECTIONS).contains(&n) || at.len() != n {
        return Err(refuse(format!(
            "a closed sweep takes two to {} sections, each with one rail parameter",
            sweep::MAX_SECTIONS
        )));
    }
    for section in sections {
        push_curve(replay, section)?;
    }
    let (mut info, mut flags) = ([0u64; 5], vec![0u8; n]);
    let mut read = |info: &mut [u64; 5], poles: &mut [f64], knots: &mut [f64]| {
        let status = unsafe {
            narwhal_occt_adapter_loft_sections(
                replay.context(),
                n,
                info.as_mut_ptr(),
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                flags.as_mut_ptr(),
            )
        };
        replay.check(status, kind)
    };
    read(&mut info, &mut [], &mut [])?;
    let width = info[1] as usize;
    let (mut poles, mut flat_u) = (vec![0.0; n * width * 4], vec![0.0; info[2] as usize]);
    read(&mut info, &mut poles, &mut flat_u)?;
    if info[3] != 1 {
        return Err(refuse("the sections could not be read back"));
    }
    if flags.iter().any(|f| *f != flags[0]) {
        return Err(refuse("the sections must be all open or all closed"));
    }
    // As in a smooth loft: one weight pattern, or the skin would miss a section.
    let weights: Vec<f64> = poles[..width * 4].chunks_exact(4).map(|p| p[3]).collect();
    if poles
        .chunks_exact(4)
        .zip(weights.iter().cycle())
        .any(|(p, w)| (p[3] - w).abs() > 1e-9)
    {
        return Err(refuse(
            "a closed sweep needs sections that share one control-point weight pattern; these do not",
        ));
    }
    let points: Vec<[f64; 3]> = poles.chunks_exact(4).map(|p| [p[0], p[1], p[2]]).collect();
    let skin = sweep::closed_sweep(&curve, &at, &points, width, tolerance).map_err(|e| {
        refuse(match e {
            sweep::Refusal::Open => "the rail is not closed".to_string(),
            sweep::Refusal::Corner => "the rail has a corner; it must be smooth".into(),
            sweep::Refusal::SamePlace => "two sections stand at the same place of the rail".into(),
            sweep::Refusal::Tolerance(d) => {
                format!("the surface stays {d:.3e} off the sweep, more than the tolerance")
            }
            sweep::Refusal::Input => "the rail and sections cannot be swept".into(),
        })
    })?;
    let rows = skin.stations + 3;
    let net: Vec<f64> = skin
        .net
        .iter()
        .enumerate()
        .flat_map(|(i, p)| [p[0], p[1], p[2], weights[i / rows]])
        .collect();
    let status = unsafe {
        narwhal_occt_adapter_replay_loft_net(
            replay.context(),
            n,
            info[0] as u32,
            3,
            width,
            rows,
            net.as_ptr(),
            flat_u.as_ptr(),
            flat_u.len(),
            skin.knots.as_ptr(),
            skin.knots.len(),
            0,
        )
    };
    replay.check(status, kind)
}

/// Width-major Euclidean control points, flat V knots and the V degree.
type SkinNet = (Vec<[f64; 3]>, Vec<f64>, u32);

/// The open-skin net through `narwhal_pure_core`'s interpolating skinner (width-major).
fn skin(
    rows: &[[f64; 3]],
    k: usize,
    width: usize,
    degree: u32,
    style: u8,
) -> Result<SkinNet, Refusal> {
    use narwhal_pure_core::loft as plan;
    // The skinner's own codes: 0 Uniform, 1 chord, 2 square-root chord.
    let knot_style = match style {
        plan::STYLE_NORMAL => 1,
        plan::STYLE_TIGHT => 2,
        _ => 0,
    };
    let mut out = vec![0.0; rows.len() * 3];
    let mut knots = vec![0.0; k + degree as usize + 2];
    let (mut q, mut values, mut knot_count) = (0u64, 0u64, 0u64);
    let status = unsafe {
        narwhal_pure_core::interpolate::narwhal_pure_core_skin_control_net(
            rows.as_ptr().cast(),
            k,
            width,
            i64::from(degree),
            knot_style,
            out.as_mut_ptr(),
            out.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut q,
            &mut values,
            &mut knot_count,
        )
    };
    if status != 0 {
        return Err(refuse(format!(
            "the loft sections could not be interpolated (skin status {status})"
        )));
    }
    knots.truncate(knot_count as usize);
    let points = out.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
    Ok((points, knots, q as u32))
}

fn loft_status(replay: &Replay, kind: &str, status: i32, cap: bool) -> Result<(), Refusal> {
    if status != 0 && cap && crate::adapter_error(status) == crate::ERROR_POLICY_REFUSED {
        return Err(refuse(
            "the loft could not be capped into an airtight solid: Cap needs planar closed end sections",
        ));
    }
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
        "loft" => loft(replay, kind, recipe)?,
        "sweep1_closed_approx" => closed_sweep(replay, kind, recipe)?,
        "sweep1" => {
            let (rail, section) = (need("rail")?, need("section")?);
            let binormal = match recipe.get("binormal") {
                None | Some(Value::Null) => None,
                Some(b) => Some(vec3(Some(b), "binormal")?),
            };
            let apex = |key: &str| match recipe.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => vec3(Some(v), key).map(Some),
            };
            let (start, end) = (apex("start_point")?, apex("end_point")?);
            if start.is_some() && end.is_some() {
                return Err(refuse(
                    "a sweep along one rail ends in a point at one end only, not at both",
                ));
            }
            push_curve(replay, rail)?;
            push_curve(replay, section)?;
            let pointer = |p: &Option<[f64; 3]>| p.as_ref().map_or(ptr::null(), |v| v.as_ptr());
            let status = unsafe {
                narwhal_occt_adapter_replay_sweep1(
                    replay.context(),
                    pointer(&binormal),
                    pointer(&start),
                    pointer(&end),
                )
            };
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
                "must be at the same positions",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":2,"inner_radius":1,"stations":[[0.5,3]],"inner_stations":[[0.4,2]]}}"#),
                "must be at the same positions",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":2,"stations":[[0.5,3]],"inner_stations":[[0.5,2]]}}"#),
                "only a thick pipe has 'inner_stations'",
            ),
            (
                format!(r#"{{"kind":"pipe","rail":{circle},"radius":2,"inner_radius":1,"stations":[[0.5,3]],"inner_stations":[[0.5,3]]}}"#),
                "inner < outer at every station",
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
            // MEASURED: with the OCCT patch series (occt_patches/README.md) the kernel
            // itself fails the 6 wall in a 10 cube instead of returning it unshelled
            let expected = if cfg!(occt_patched) && json.contains(r#""thickness":6"#) {
                crate::ERROR_KERNEL_FAILURE
            } else {
                ERROR_POLICY_REFUSED
            };
            assert_eq!(r.code, expected, "{json}: {}", r.detail);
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

    /// #60: each wall of a thick pipe follows its own radii through the same stations. The
    /// volumes are the integrals of pi (outer^2 - inner^2) along a straight 10-unit rail.
    /// Mitred corners: a pipe's volume is its section's area times the length of its rail.
    #[test]
    fn pipes_keep_their_section_round_a_corner() {
        use std::f64::consts::PI;
        let (flat, open) = ("[0,0,0],[10,0,0],[10,10,0]", "[0,0,0],[10,0,0],[18,6,0]");
        let closed = "[0,0,0],[8,0,0],[8,6,0],[0,6,0],[0,0,0]";
        let space = "[0,0,0],[10,0,0],[10,10,0],[10,10,10]";
        for (points, length, faces) in [
            (flat, 20.0, 4),
            (open, 20.0, 4),
            (space, 30.0, 5),
            (closed, 28.0, 4),
        ] {
            for (extra, area) in [("", 0.25), (r#","inner_radius":0.25"#, 0.1875)] {
                let json = format!(
                    r#"{{"kind":"pipe","rail":{{"ctype":"polyline","points":[{points}]}},"radius":0.5,"cap":"Flat"{extra}}}"#
                );
                let brep = crate::recipe::replay_recipe(json.as_bytes(), 0)
                    .unwrap_or_else(|e| panic!("{json}: {}", e.detail));
                let report = loft_inspect(&brep);
                assert_eq!((report.valid, report.airtight), (1, 1), "{json}");
                if extra.is_empty() {
                    assert_eq!(report.face_count, faces, "{json}");
                }
                let (got, want) = (loft_volume(&brep), area * PI * length);
                assert!(
                    (got - want).abs() < 1e-9 * want,
                    "{json}: {got}, not {want}"
                );
            }
        }
        // A drop: its only corner is where the closed rail starts and ends.
        let (x, y) = (4.5, 1.5 * 3.0_f64.sqrt());
        let json = format!(
            r#"{{"kind":"pipe","radius":0.5,"cap":"Flat","rail":{{"ctype":"polycurve","segments":[
                {{"ctype":"line","a":[0,0,0],"b":[{x},{},0]}},
                {{"ctype":"arc","center":[6,0,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":3,"start":{},"end":{}}},
                {{"ctype":"line","a":[{x},{y},0],"b":[0,0,0]}}]}}}}"#,
            -y,
            -2.0 * PI / 3.0,
            2.0 * PI / 3.0
        );
        let brep = crate::recipe::replay_recipe(json.as_bytes(), 0)
            .unwrap_or_else(|e| panic!("{json}: {}", e.detail));
        let (got, want) = (
            loft_volume(&brep),
            0.25 * PI * (2.0 * 27.0_f64.sqrt() + 4.0 * PI),
        );
        assert!((got - want).abs() < 1e-7 * want, "{got}, not {want}");
        // A recipe without caps is another path; round a closed rail it encloses the same volume.
        let json = format!(
            r#"{{"kind":"pipe","rail":{{"ctype":"polyline","points":[{closed}]}},"radius":0.5}}"#
        );
        let brep = crate::recipe::replay_recipe(json.as_bytes(), 0).unwrap();
        let (got, want) = (loft_volume(&brep), 0.25 * PI * 28.0);
        assert!((got - want).abs() < 1e-9 * want, "{got}, not {want}");
    }

    #[test]
    fn thick_pipe_walls_follow_their_own_stations() {
        use std::f64::consts::PI;
        let volume = |json: &str| {
            let brep = crate::recipe::replay_recipe(json.as_bytes(), 0)
                .unwrap_or_else(|e| panic!("{json}: {}", e.detail));
            let report = loft_inspect(&brep);
            assert_eq!((report.valid, report.airtight), (1, 1), "{json}");
            let mut props = [0.0_f64; 5];
            let status = unsafe {
                crate::narwhal_geometry_core_volume_properties_v1(
                    brep.as_ptr(),
                    brep.len(),
                    1e-9,
                    1,
                    props.as_mut_ptr(),
                )
            };
            assert_eq!(status, 0, "{json}");
            props[0]
        };
        let pipe = |blend: &str, cap: &str| {
            format!(
                r#"{{"kind":"pipe","rail":{{"ctype":"line","a":[0,0,0],"b":[10,0,0]}},"radius":2,"inner_radius":1,"stations":[[0.5,3]],"inner_stations":[[0.5,2.5]],"blend":"{blend}","cap":"{cap}"}}"#
            )
        };
        // Global: frustums, mean square (a^2 + ab + b^2) / 3 per half.
        let global = 10.0 * PI * ((4.0 + 6.0 + 9.0) / 3.0 - (1.0 + 2.5 + 6.25) / 3.0);
        // Local: the S-curve w has mean 1/2 and mean square 13/35.
        let w2 = 13.0 / 35.0;
        let local = 10.0 * PI * ((4.0 + 2.0 + w2) - (1.0 + 1.5 + 2.25 * w2));
        for (blend, want) in [("Global", global), ("Local", local)] {
            let v = volume(&pipe(blend, "Flat"));
            assert!((v - want).abs() < 1e-2, "{blend}: {v}, not {want}");
            // Round caps add a half sphere of each wall's end radius at both ends.
            let v = volume(&pipe(blend, "Round"));
            let want = want + 4.0 / 3.0 * PI * (8.0 - 1.0);
            assert!((v - want).abs() < 1e-2, "{blend} Round: {v}, not {want}");
        }
        // No caps: the two open walls.
        let open = crate::recipe::replay_recipe(pipe("Local", "None").as_bytes(), 0).unwrap();
        let report = loft_inspect(&open);
        assert_eq!((report.valid, report.airtight), (1, 0));
    }

    /// #60: flat caps close a pipe along a freeform curve, whose tube OCCT only approximates:
    /// plain, hollow and hollow with a station. A tube that does not meet itself holds pi r^2
    /// times its rail's length (Pappus), here the length of the cubic summed from 20000 chords.
    #[test]
    fn flat_caps_close_pipes_along_a_freeform_rail() {
        use std::f64::consts::PI;
        let poles = [
            [0.0_f64, 0.0, 0.0],
            [5.0, 8.0, 0.0],
            [10.0, -8.0, 6.0],
            [15.0, 4.0, 0.0],
        ];
        let at = |t: f64| {
            let s = 1.0 - t;
            let w = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
            [0, 1, 2].map(|k| (0..4).map(|i| w[i] * poles[i][k]).sum::<f64>())
        };
        let n = 20_000;
        let length: f64 = (0..n)
            .map(|i| {
                let (a, b) = (
                    at(f64::from(i) / f64::from(n)),
                    at(f64::from(i + 1) / f64::from(n)),
                );
                (0..3)
                    .map(|k| (b[k] - a[k]) * (b[k] - a[k]))
                    .sum::<f64>()
                    .sqrt()
            })
            .sum();
        let rail = serde_json::json!({"ctype": "nurbs", "degree": 3, "poles": poles,
            "weights": [1, 1, 1, 1], "knots": [0, 0, 0, 1, 1, 1]});
        for (extra, want, faces) in [
            (serde_json::json!({}), Some(1.0), 3),
            (serde_json::json!({"inner_radius": 0.5}), Some(0.75), 4),
            (
                serde_json::json!({"inner_radius": 0.5, "blend": "Local", "stations": [[0.5, 1.25]],
                    "inner_stations": [[0.5, 0.75]]}),
                None,
                4,
            ),
        ] {
            let mut json = serde_json::json!({"kind": "pipe", "rail": rail, "radius": 1,
                "cap": "Flat"});
            for (k, v) in extra.as_object().unwrap() {
                json[k] = v.clone();
            }
            let brep = crate::recipe::replay_recipe(json.to_string().as_bytes(), 0)
                .unwrap_or_else(|e| panic!("{extra}: {}", e.detail));
            let report = loft_inspect(&brep);
            assert_eq!((report.valid, report.airtight), (1, 1), "{extra}");
            assert_eq!(report.face_count, faces, "{extra}");
            let Some(area) = want else { continue };
            let mut props = [0.0_f64; 5];
            let status = unsafe {
                crate::narwhal_geometry_core_volume_properties_v1(
                    brep.as_ptr(),
                    brep.len(),
                    1e-9,
                    1,
                    props.as_mut_ptr(),
                )
            };
            assert_eq!(status, 0, "{extra}");
            let want = area * PI * length;
            assert!(
                (props[0] - want).abs() < 1e-3 * want,
                "{extra}: {} not {want}",
                props[0]
            );
        }
    }

    fn loft_inspect(bytes: &[u8]) -> crate::NarwhalBrepInspectionV1 {
        let mut out = crate::NarwhalBrepInspectionV1::default();
        let status = unsafe {
            crate::narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut out)
        };
        assert_eq!(status, 0, "inspect_brep failed with {status}");
        out
    }

    fn loft_distances(bytes: &[u8], points: &[[f64; 3]]) -> Vec<f64> {
        let mut out = vec![0.0; points.len()];
        let status = unsafe {
            crate::exact_conversion::narwhal_geometry_core_distances_v1(
                bytes.as_ptr(),
                bytes.len(),
                points.as_ptr().cast(),
                points.len(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        out
    }

    fn loft_volume(bytes: &[u8]) -> f64 {
        let mut out = [0.0; 5];
        let status = unsafe {
            crate::narwhal_geometry_core_volume_properties_v1(
                bytes.as_ptr(),
                bytes.len(),
                1e-12,
                0,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        out[0]
    }

    fn circle_at(z: f64, r: f64) -> String {
        format!(r#"{{"ctype":"circle","center":[0,0,{z}],"normal":[0,0,1],"radius":{r}}}"#)
    }

    fn ring(z: f64, r: f64, n: usize) -> Vec<[f64; 3]> {
        (0..n)
            .map(|i| {
                let a = std::f64::consts::TAU * i as f64 / n as f64 + 0.1;
                [r * a.dcos(), r * a.dsin(), z]
            })
            .collect()
    }

    fn loft_json(curves: &[String], extra: &str) -> String {
        format!(
            r#"{{"kind":"loft","curves":[{}]{extra}}}"#,
            curves.join(",")
        )
    }

    fn loft_bytes(json: &str) -> Vec<u8> {
        crate::recipe::replay_recipe(json.as_bytes(), 0)
            .unwrap_or_else(|r| panic!("{json}: {}", r.detail))
    }

    #[test]
    fn loft_two_circles_is_one_exact_face_in_every_style() {
        let (r, h) = (2.0, 5.0);
        let curves = [circle_at(0.0, r), circle_at(h, r)];
        for style in ["Straight", "Normal", "Tight", "Uniform", "Loose"] {
            let json = loft_json(&curves, &format!(r#","style":"{style}""#));
            let shape = loft_inspect(&loft_bytes(&json));
            assert_eq!(shape.face_count, 1, "{style}: {shape:?}");
            assert_eq!(shape.valid, 1, "{style}");
            assert_eq!(
                shape.cylinder_faces + shape.bspline_faces,
                1,
                "{style}: one cylinder or exact B-spline face, never facets: {shape:?}"
            );
            assert_eq!(shape.plane_faces, 0, "{style}");
            // The surface IS the cylinder: points on it are at distance 0.
            let mut probes = ring(0.37 * h, r, 7);
            probes.extend(ring(0.81 * h, r, 5));
            for d in loft_distances(&loft_bytes(&json), &probes) {
                assert!(d < 1e-7, "{style}: {d}");
            }
        }
        // Straight between coaxial circles is OCCT's own cylinder.
        let straight = loft_inspect(&loft_bytes(&loft_json(&curves, r#","style":"Straight""#)));
        assert_eq!(straight.cylinder_faces, 1, "{straight:?}");
    }

    #[test]
    fn capped_loft_is_an_airtight_solid_with_the_closed_form_volume() {
        let (r, h) = (2.0, 5.0);
        let pi = std::f64::consts::PI;
        let cylinder = [circle_at(0.0, r), circle_at(h, r)];
        let (r0, r1) = (3.0, 1.0);
        let frustum = [circle_at(0.0, r0), circle_at(h, r1)];
        let frustum_volume = pi * h * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0;
        for style in ["Straight", "Normal", "Loose"] {
            for (curves, volume) in [(&cylinder, pi * r * r * h), (&frustum, frustum_volume)] {
                let json = loft_json(curves, &format!(r#","style":"{style}","cap":true"#));
                let bytes = loft_bytes(&json);
                let solid = loft_inspect(&bytes);
                assert_eq!(solid.valid, 1, "{style}");
                assert_eq!(solid.airtight, 1, "{style}: {solid:?}");
                assert_eq!(solid.face_count, 3, "{style}: {solid:?}");
                assert_eq!(solid.plane_faces, 2, "{style}: {solid:?}");
                let measured = loft_volume(&bytes);
                let rel = (measured - volume).abs() / volume;
                assert!(rel < 1e-9, "{style}: volume {measured} vs {volume} ({rel})");
            }
        }
        // An apex taper closes one end; Cap closes the other: a cone.
        let cone = loft_json(
            &[circle_at(0.0, r)],
            &format!(r#","style":"Straight","cap":true,"end_point":[0,0,{h}]"#),
        );
        let solid = loft_inspect(&loft_bytes(&cone));
        assert_eq!(solid.airtight, 1, "{solid:?}");
        let volume = pi * r * r * h / 3.0;
        assert!(
            (solid.volume - volume).abs() / volume < 1e-9,
            "{}",
            solid.volume
        );
    }

    #[test]
    fn smooth_loft_interpolates_every_section_and_straight_is_ruled() {
        // Middle circle bigger: a skin bulges through it; Straight has a crease there.
        let curves = [
            circle_at(0.0, 2.0),
            circle_at(4.0, 3.0),
            circle_at(8.0, 2.0),
        ];
        for style in ["Normal", "Tight", "Uniform", "Straight"] {
            let bytes = loft_bytes(&loft_json(&curves, &format!(r#","style":"{style}""#)));
            let shape = loft_inspect(&bytes);
            assert_eq!(shape.valid, 1, "{style}");
            let mut on = ring(0.0, 2.0, 5);
            on.extend(ring(4.0, 3.0, 7));
            on.extend(ring(8.0, 2.0, 5));
            for d in loft_distances(&bytes, &on) {
                assert!(d < 1e-7, "{style}: a section is not on the surface ({d})");
            }
            // Between the sections a smooth skin is NOT the straight cone (r = 2.5 at z = 2).
            let chord = loft_distances(&bytes, &ring(2.0, 2.5, 5));
            if style == "Straight" {
                assert_eq!(shape.face_count, 2, "ruled: one face per span");
                assert!(chord.iter().all(|d| *d < 1e-7), "{chord:?}");
            } else {
                assert_eq!(shape.face_count, 1, "{style}");
                assert_eq!(shape.bspline_faces, 1, "{style}");
                assert!(
                    chord.iter().all(|d| *d > 1e-3),
                    "{style}: not smooth in V {chord:?}"
                );
            }
        }
        // A taper to a point: the skin runs from the apex through both sections.
        for style in ["Normal", "Loose"] {
            let json = loft_json(
                &[circle_at(4.0, 3.0), circle_at(8.0, 2.0)],
                &format!(r#","style":"{style}","start_point":[0,0,0]"#),
            );
            let bytes = loft_bytes(&json);
            assert_eq!(loft_inspect(&bytes).valid, 1, "{style}");
            let mut on = vec![[0.0, 0.0, 0.0]];
            on.extend(ring(8.0, 2.0, 5));
            for d in loft_distances(&bytes, &on) {
                assert!(
                    d < 1e-7,
                    "{style}: apex or end section off the surface ({d})"
                );
            }
        }
        // Loose: the sections are control rows, so the middle one is NOT on the surface.
        let loose = loft_bytes(&loft_json(&curves, r#","style":"Loose""#));
        assert!(loft_distances(&loose, &ring(4.0, 3.0, 3))
            .iter()
            .all(|d| *d > 1e-3));
    }

    #[test]
    fn closed_loft_wraps_back_to_the_first_section() {
        // Four circles standing around the z axis (a ring of a torus, major 10, minor 1).
        let at = |a: f64| {
            let (c, s) = (a.dcos(), a.dsin());
            format!(
                r#"{{"ctype":"circle","center":[{},{},0],"normal":[{},{},0],"radius":1}}"#,
                10.0 * c,
                10.0 * s,
                -s,
                c
            )
        };
        let curves: Vec<String> = (0..4)
            .map(|i| at(i as f64 * std::f64::consts::FRAC_PI_2))
            .collect();
        for style in ["Normal", "Loose", "Straight"] {
            let open = loft_inspect(&loft_bytes(&loft_json(
                &curves,
                &format!(r#","style":"{style}","closed":true"#),
            )));
            assert_eq!(open.valid, 1, "{style}: {open:?}");
            let solid = loft_inspect(&loft_bytes(&loft_json(
                &curves,
                &format!(r#","style":"{style}","closed":true,"cap":true"#),
            )));
            assert_eq!(
                solid.airtight, 1,
                "{style}: a closed ring of closed sections bounds a solid {solid:?}"
            );
            assert!(solid.volume > 0.0, "{style}");
            // It closes on ITSELF: no cap disc, one face per span (one for a skin).
            assert_eq!(solid.plane_faces, 0, "{style}: {solid:?}");
            let spans = if style == "Straight" { 4 } else { 1 };
            assert_eq!(solid.face_count, spans, "{style}: {solid:?}");
        }
        let bytes = loft_bytes(&loft_json(&curves, r#","style":"Normal","closed":true"#));
        let on: Vec<[f64; 3]> = [
            [11.0, 0.0, 0.0],
            [0.0, 9.0, 0.0],
            [-10.0, 0.0, 1.0],
            [0.0, -11.0, 0.0],
        ]
        .into();
        for d in loft_distances(&bytes, &on) {
            assert!(d < 1e-7, "closed skin misses a section ({d})");
        }
    }

    #[test]
    fn loft_refusals_are_named() {
        let c = [circle_at(0.0, 1.0), circle_at(2.0, 1.0)];
        let line = r#"{"ctype":"line","a":[0,0,0],"b":[1,0,0]}"#.to_string();
        for (json, needle) in [
            (loft_json(&c, r#","style":"Developable""#), "Developable"),
            (
                loft_json(&c, r#","style":"Wavy""#),
                "\"wavy\" is not implemented",
            ),
            (loft_json(&c[..1], ""), "at least two sections"),
            (
                loft_json(&[c[0].clone(), c[0].clone()], ""),
                "two neighbouring sections are identical",
            ),
            (loft_json(&[], ""), "at least one curve"),
            (
                loft_json(&[c[0].clone(), line.clone()], ""),
                "all open or all closed",
            ),
            (loft_json(&c, r#","closed":true"#), "at least 3 section"),
            (
                loft_json(&c, r#","closed":true,"start_point":[0,0,-1]"#),
                "Point option",
            ),
            (
                loft_json(
                    &[
                        line.clone(),
                        r#"{"ctype":"line","a":[0,1,0],"b":[1,1,0]}"#.into(),
                    ],
                    r#","cap":true"#,
                ),
                "closed section curves",
            ),
            (loft_json(&c, r#","bogus":1"#), "unsupported key 'bogus'"),
        ] {
            let r = crate::recipe::replay_recipe(json.as_bytes(), 0).expect_err(&json);
            assert!(r.detail.contains(needle), "{json}: {}", r.detail);
        }
        // Different control-point weights cannot share one interpolating skin.
        let square =
            r#"{"ctype":"polyline","points":[[-1,-1,2],[1,-1,2],[1,1,2],[-1,1,2],[-1,-1,2]]}"#;
        let json = loft_json(
            &[c[0].clone(), square.into(), circle_at(4.0, 1.0)],
            r#","style":"Normal""#,
        );
        let r = crate::recipe::replay_recipe(json.as_bytes(), 0).expect_err("weights");
        assert!(r.detail.contains("weight pattern"), "{}", r.detail);
    }
}
