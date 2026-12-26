//! Native recipe replay of the operand-modifying kinds: `fillet` / `chamfer` (uniform,
//! explicit edges, selective edge targets and variable endpoint laws), `face`,
//! `local_move` (through the in-process native edit session) and `brep_data`.
//!
//! Mirrors `occt_backend.from_recipe`'s branches, `bevel_edges`, `_set_bevel_laws`,
//! `_local_tolerances`, `_local_resolve_target` and `shape_from_brep_data`. Rust owns the
//! parsing, validation, signature matching and law orientation; OCCT runs in
//! `cpp/recipe_bevels.inc`.
use narwhal_detmath::DetMath;

use crate::recipe::{refuse, write_detail, Refusal, Replay};
use crate::recipe_profiles::{knot_arrays, truthy};
use crate::{
    span_metadata_is_valid, spans_overlap, NarwhalLocalMoveCertificateV3, ERROR_INVALID_ARGUMENT,
    ERROR_LIMIT_EXCEEDED, ERROR_UNEXPECTED_FAILURE, MAX_BUFFER_BYTES, VALIDATION_COMMIT,
};
use serde_json::{json, Map, Value};
use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

/// `occt_backend.ANALYTIC_RECOGNITION_TOL`, the `shape_from_brep_data` default.
const ANALYTIC_RECOGNITION_TOL: f64 = 1e-9;

extern "C" {
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_match_edges(
        display: *const u8,
        display_length: usize,
        operand: *const u8,
        operand_length: usize,
        tolerance: f64,
        out: *mut u64,
        capacity: usize,
        count: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_edge_faces(
        data: *const u8,
        length: usize,
        index: u64,
        out: *mut u64,
        capacity: usize,
        count: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_continuity_counts(
        data: *const u8,
        length: usize,
        counts: *mut u64,
    ) -> i32;
    fn narwhal_occt_adapter_replay_bevel_sections(
        context: *mut c_void,
        chosen: *const u64,
        count: usize,
        laws: *const f64,
        out: *mut f64,
    ) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_bevel_affected_edges(
        data: *const u8,
        length: usize,
        chamfer: u32,
        size: f64,
        chosen: *const u64,
        count: usize,
        out: *mut u64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_part_count(
        context: *mut c_void,
        kind: u32,
        count: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_face_at(context: *mut c_void, index: u64) -> i32;
    fn narwhal_occt_adapter_replay_tolerance_inputs(context: *mut c_void, out: *mut f64) -> i32;
    fn narwhal_occt_adapter_replay_signatures(
        context: *mut c_void,
        kind: u32,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_bevel_take_bytes(
        context: *mut c_void,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_take_text(output: *mut u8, capacity: usize) -> i32;
    fn narwhal_occt_adapter_replay_bevel_pop(context: *mut c_void) -> i32;
    fn narwhal_occt_adapter_replay_bytes(
        context: *mut c_void,
        input: *const u8,
        length: usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_edge_ends(
        context: *mut c_void,
        index: u64,
        out: *mut f64,
        usable: *mut u32,
    ) -> i32;
    fn narwhal_occt_adapter_replay_bevel_contours(
        context: *mut c_void,
        chosen: *const u64,
        count: usize,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_replay_bevel(
        context: *mut c_void,
        chamfer: u32,
        size: f64,
        chosen: *const u64,
        count: usize,
        laws: *const f64,
        trim_and_join: u32,
    ) -> i32;
    fn narwhal_occt_adapter_brep_data_new(sew_tolerance: f64) -> *mut c_void;
    fn narwhal_occt_adapter_brep_data_free(build: *mut c_void);
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_brep_data_edge(
        build: *mut c_void,
        poles: *const f64,
        weights: *const f64,
        pole_count: usize,
        knots: *const f64,
        mults: *const i32,
        knot_count: usize,
        degree: i32,
    ) -> i32;
    #[allow(clippy::too_many_arguments)]
    fn narwhal_occt_adapter_brep_data_face(
        build: *mut c_void,
        poles: *const f64,
        weights: *const f64,
        cu: usize,
        cv: usize,
        knots_u: *const f64,
        mults_u: *const i32,
        nku: usize,
        knots_v: *const f64,
        mults_v: *const i32,
        nkv: usize,
        degree_u: i32,
        degree_v: i32,
        analytic_tolerance: f64,
        trims: *const u64,
        loop_sizes: *const usize,
        loop_outer: *const u32,
        loop_count: usize,
        reversed: u32,
    ) -> i32;
    fn narwhal_occt_adapter_brep_data_finish(
        build: *mut c_void,
        context: *mut c_void,
        airtight: *mut i32,
    ) -> i32;
}

const FACE: u32 = 1;
const EDGE: u32 = 2;
const VERTEX: u32 = 3;

fn component_code(name: &str) -> Option<u32> {
    match name {
        "face" => Some(FACE),
        "edge" => Some(EDGE),
        "vertex" => Some(VERTEX),
        _ => None,
    }
}

/// `occt_backend._local_tolerances`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tolerances {
    pub build: f64,
    pub sew: f64,
    pub compare: f64,
    pub extent: f64,
    pub input: f64,
}

/// Python `math.ulp` for a finite positive value.
fn ulp(x: f64) -> f64 {
    let x = x.abs();
    if x == f64::MAX {
        return x - f64::from_bits(x.to_bits() - 1);
    }
    f64::from_bits(x.to_bits() + 1) - x
}

/// `_local_tolerances` from the measured inputs `[lo3, hi3, tolV, tolE, tolF, conf, pconf]`.
pub fn tolerances_from(m: &[f64; 11]) -> Result<Tolerances, Refusal> {
    let (low, high) = (&m[0..3], &m[3..6]);
    let (confusion, pconfusion) = (m[9], m[10]);
    let span = (0..3)
        .map(|i| high[i] - low[i])
        .fold(f64::NEG_INFINITY, |a, b| if b > a { b } else { a });
    let extent = if confusion > span { confusion } else { span };
    let coordinate = low
        .iter()
        .chain(high)
        .fold(1.0f64, |a, &v| if v.abs() > a { v.abs() } else { a });
    let input = [m[6], m[7], m[8]]
        .into_iter()
        .fold(m[6], |a, b| if b > a { b } else { a });
    let loose_limit = (1000.0 * confusion).max(extent * 1e-4);
    if input > loose_limit {
        return Err(refuse(format!(
            "local move refused: input tolerance {input} is too large for shape extent {extent}"
        )));
    }
    let compare = pconfusion
        .max(64.0 * ulp(coordinate))
        .max((input / 8.0).min(extent * 1e-10));
    let build = confusion.max(input).max(8.0 * compare);
    Ok(Tolerances {
        build,
        sew: (4.0 * build).min(loose_limit),
        compare,
        extent,
        input,
    })
}

/// Prefix a refusal with the recipe kind unless it already names it.
fn named(kind: &str, refusal: Refusal) -> Refusal {
    let quoted = format!("{kind:?}");
    if refusal.detail.contains(&quoted) {
        return refusal;
    }
    Refusal {
        code: refusal.code,
        detail: format!("the {quoted} recipe: {}", refusal.detail),
    }
}

fn local_tolerances(replay: &Replay, kind: &str) -> Result<Tolerances, Refusal> {
    let mut m = [0.0f64; 11];
    let status =
        unsafe { narwhal_occt_adapter_replay_tolerance_inputs(replay.context(), m.as_mut_ptr()) };
    replay.check(status, kind)?;
    tolerances_from(&m).map_err(|r| named(kind, r))
}

fn part_count(replay: &Replay, kind: &str, component: u32) -> Result<usize, Refusal> {
    let mut count = 0usize;
    let status =
        unsafe { narwhal_occt_adapter_replay_part_count(replay.context(), component, &mut count) };
    replay.check(status, kind)?;
    Ok(count)
}

fn take_text(
    replay: &Replay,
    kind: &str,
    status: i32,
    required: usize,
) -> Result<Vec<u8>, Refusal> {
    replay.check(status, kind)?;
    if required > MAX_BUFFER_BYTES {
        return Err(Refusal {
            code: crate::ERROR_LIMIT_EXCEEDED,
            detail: format!("the {kind:?} operand exceeds the 512 MiB transport limit"),
        });
    }
    let mut out = vec![0u8; required];
    let status = unsafe { narwhal_occt_adapter_replay_take_text(out.as_mut_ptr(), out.len()) };
    replay.check(status, kind)?;
    Ok(out)
}

/// One `local_subobject_signature`, decoded from the C++ measurement.
#[derive(Debug, Clone)]
pub struct Signature {
    pub component: &'static str,
    pub kind: String,
    pub measure: f64,
    pub centroid: [f64; 3],
    pub bounds: [[f64; 3]; 2],
    pub adjacency: Value,
    /// The measure and centroid builds before #404 gave a face on a knotted extrusion (they
    /// integrated it across the basis knots), so a target persisted then still resolves.
    pub legacy: Option<(f64, [f64; 3])>,
}

fn hex_f64(token: &str) -> Option<f64> {
    u64::from_str_radix(token, 16).ok().map(f64::from_bits)
}

fn names(field: &str) -> Vec<String> {
    let mut list: Vec<String> = if field.is_empty() {
        Vec::new()
    } else {
        field.split(',').map(str::to_string).collect()
    };
    list.sort();
    list
}

/// Decode the C++ signature lines into Python-shaped signatures (sorted adjacency lists).
pub fn parse_signatures(text: &str, component: u32) -> Option<Vec<Signature>> {
    let name = match component {
        FACE => "face",
        EDGE => "edge",
        _ => "vertex",
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let numbers: Vec<f64> = fields
            .get(1)?
            .split(' ')
            .map(hex_f64)
            .collect::<Option<_>>()?;
        let legacy = match numbers.len() {
            10 => None,
            14 if component == FACE => Some((numbers[10], [numbers[11], numbers[12], numbers[13]])),
            _ => return None,
        };
        let adjacency = match component {
            FACE => {
                let types = names(fields.get(2)?);
                let degenerated: u64 = fields.get(3)?.parse().ok()?;
                json!({"edge_types": types, "real_boundaries": types.len(),
                       "degenerated": degenerated})
            }
            EDGE => {
                let faces = names(fields.get(2)?);
                let mut valences: Vec<u64> = if fields.get(3)?.is_empty() {
                    Vec::new()
                } else {
                    fields[3]
                        .split(',')
                        .map(|v| v.parse().ok())
                        .collect::<Option<_>>()?
                };
                valences.sort_unstable();
                json!({"face_types": faces, "endpoint_valences": valences})
            }
            _ => {
                let edges = names(fields.get(2)?);
                let faces = names(fields.get(3)?);
                let valence: u64 = fields.get(4)?.parse().ok()?;
                json!({"edge_types": edges, "face_types": faces, "edge_valence": valence})
            }
        };
        out.push(Signature {
            component: name,
            kind: fields[0].to_string(),
            measure: numbers[0],
            centroid: [numbers[1], numbers[2], numbers[3]],
            bounds: [
                [numbers[4], numbers[5], numbers[6]],
                [numbers[7], numbers[8], numbers[9]],
            ],
            adjacency,
            legacy,
        });
    }
    Some(out)
}

fn signatures(replay: &Replay, kind: &str, component: u32) -> Result<Vec<Signature>, Refusal> {
    let mut required = 0usize;
    let status = unsafe {
        narwhal_occt_adapter_replay_signatures(replay.context(), component, &mut required)
    };
    let text = take_text(replay, kind, status, required)?;
    std::str::from_utf8(&text)
        .ok()
        .and_then(|t| parse_signatures(t, component))
        .ok_or_else(|| {
            refuse(format!(
                "the {kind:?} operand's signatures could not be read"
            ))
        })
}

/// Python `==` between JSON values (numbers by value, `True == 1`).
pub fn py_eq(a: &Value, b: &Value) -> bool {
    fn num(v: &Value) -> Option<f64> {
        match v {
            Value::Bool(b) => Some(f64::from(u8::from(*b))),
            Value::Number(n) => n.as_f64(),
            _ => None,
        }
    }
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Null, Value::Null) => true,
        _ => match (num(a), num(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        },
    }
}

/// Python `float(v)`: Ok(None) is the TypeError the matcher treats as "no match". A string
/// would need Python's float grammar, so it is refused instead of guessed.
fn py_float(v: &Value) -> Result<Option<f64>, Refusal> {
    match v {
        Value::Number(n) => Ok(n.as_f64()),
        Value::Bool(b) => Ok(Some(f64::from(u8::from(*b)))),
        Value::String(_) => Err(refuse(
            "a persisted target signature holds a number as text; refused rather than guessed",
        )),
        _ => Ok(None),
    }
}

/// `[float(x) for x in v]`; Ok(None) on a TypeError.
fn py_floats(v: &Value) -> Result<Option<Vec<f64>>, Refusal> {
    match v {
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match py_float(item)? {
                    Some(x) => out.push(x),
                    None => return Ok(None),
                }
            }
            Ok(Some(out))
        }
        Value::String(_) | Value::Object(_) => Err(refuse(
            "a persisted target signature holds a non-list coordinate; refused rather than guessed",
        )),
        _ => Ok(None),
    }
}

/// Match a persisted local-move/bevel target signature against a candidate part signature.
pub fn signature_matches(
    candidate: &Signature,
    target: &Value,
    tolerances: &Tolerances,
) -> Result<bool, Refusal> {
    let Some(target) = target.as_object() else {
        return Ok(false);
    };
    if !target
        .get("version")
        .is_some_and(|v| py_eq(v, &Value::from(1)))
    {
        return Ok(false);
    }
    const REQUIRED: [&str; 6] = [
        "component",
        "type",
        "measure",
        "centroid",
        "bounds",
        "adjacency",
    ];
    if REQUIRED.iter().any(|k| !target.contains_key(*k)) {
        return Ok(false);
    }
    if !py_eq(&Value::from(candidate.component), &target["component"])
        || !py_eq(&Value::from(candidate.kind.as_str()), &target["type"])
    {
        return Ok(false);
    }
    if !py_eq(&candidate.adjacency, &target["adjacency"]) {
        return Ok(false);
    }
    let Some(measure) = py_float(&target["measure"])? else {
        return Ok(false);
    };
    let Some(centroid) = py_floats(&target["centroid"])? else {
        return Ok(false);
    };
    let bounds: Vec<Vec<f64>> =
        match &target["bounds"] {
            Value::Array(corners) => {
                let mut out = Vec::new();
                for corner in corners {
                    match py_floats(corner)? {
                        Some(c) => out.push(c),
                        None => return Ok(false),
                    }
                }
                out
            }
            Value::String(_) | Value::Object(_) => return Err(refuse(
                "a persisted target signature holds non-list bounds; refused rather than guessed",
            )),
            _ => return Ok(false),
        };
    if centroid.len() != 3 || bounds.len() != 2 || bounds.iter().any(|c| c.len() != 3) {
        return Ok(false);
    }
    if !std::iter::once(measure)
        .chain(centroid.iter().copied())
        .chain(bounds.iter().flatten().copied())
        .all(f64::is_finite)
    {
        return Ok(false);
    }
    let mass_tolerance = 2.5e-7 * tolerances.compare.max(measure.abs());
    let compare = tolerances.compare;
    let same = |(mass, centre): (f64, [f64; 3])| {
        (mass - measure).abs() <= mass_tolerance
            && (0..3).all(|i| (centre[i] - centroid[i]).abs() <= compare)
    };
    if !same((candidate.measure, candidate.centroid)) && !candidate.legacy.is_some_and(same) {
        return Ok(false);
    }
    Ok((0..2).all(|side| {
        (0..3).all(|axis| (candidate.bounds[side][axis] - bounds[side][axis]).abs() <= compare)
    }))
}

fn distance(a: &[f64; 3], b: &[f64]) -> f64 {
    (0.0 + (a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
}

/// `occt_backend._local_resolve_target`: the unique 0-based part matching `target`.
pub fn resolve_in(
    parts: &[Signature],
    component: &str,
    hint: &Value,
    target: &Value,
    tolerances: &Tolerances,
) -> Result<usize, Refusal> {
    let well_formed = target
        .as_object()
        .and_then(|t| t.get("component"))
        .is_some_and(|c| py_eq(c, &Value::from(component)));
    if !well_formed {
        return Err(refuse(
            "local move refused: persisted target signature is missing or malformed",
        ));
    }
    let mut matches = Vec::new();
    for (position, candidate) in parts.iter().enumerate() {
        if signature_matches(candidate, target, tolerances)? {
            matches.push(position);
        }
    }
    if matches.is_empty() && component == "vertex" {
        let point = match target.get("centroid") {
            Some(v) => py_floats(v)?,
            None => None,
        };
        if let Some(point) = point.filter(|p| p.len() == 3) {
            matches = parts
                .iter()
                .enumerate()
                .filter(|(_, v)| distance(&v.centroid, &point) <= tolerances.compare)
                .map(|(i, _)| i)
                .collect();
        }
    }
    if matches.len() != 1 {
        return Err(refuse(format!(
            "local move refused: persisted target signature resolved to {} {component}s instead of one (stored index hint {hint})",
            matches.len()
        )));
    }
    Ok(matches[0])
}

/// Python `int(x)` on a JSON number (truncation); anything else is refused by name.
fn py_int(value: &Value, kind: &str, what: &str) -> Result<i64, Refusal> {
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => n
            .as_i64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite() && f.abs() < 9.0e18)
                    .map(|f| f.trunc() as i64)
            })
            .ok_or_else(|| refuse(format!("the {kind:?} recipe's {what} is not an integer"))),
        _ => Err(refuse(format!(
            "the {kind:?} recipe's {what} is not an integer"
        ))),
    }
}

fn number(value: &Value, kind: &str, what: &str) -> Result<f64, Refusal> {
    match value {
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| refuse(format!("the {kind:?} recipe's {what} is not a number"))),
        _ => Err(refuse(format!(
            "the {kind:?} recipe's {what} is not a number"
        ))),
    }
}

fn need<'a>(recipe: &'a Map<String, Value>, kind: &str, key: &str) -> Result<&'a Value, Refusal> {
    recipe
        .get(key)
        .ok_or_else(|| refuse(format!("the {kind:?} recipe is missing '{key}'")))
}

/// `recipe.get(key)` with JSON null read as Python None.
fn optional<'a>(recipe: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    recipe.get(key).filter(|v| !v.is_null())
}

fn edge_ends(replay: &Replay, kind: &str, index: u64) -> Result<[f64; 6], Refusal> {
    let mut out = [0.0f64; 6];
    let mut usable = 0u32;
    let status = unsafe {
        narwhal_occt_adapter_replay_edge_ends(
            replay.context(),
            index,
            out.as_mut_ptr(),
            &mut usable,
        )
    };
    replay.check(status, kind)?;
    if usable == 0 {
        return Err(refuse(format!(
            "the {kind:?} recipe: edge {index} has no usable fillet endpoints"
        )));
    }
    Ok(out)
}

fn dist(a: &[f64], b: &[f64]) -> f64 {
    (0.0 + (a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
}

/// Optional `trim_and_join` key on `fillet`/`chamfer` recipes (default `true`).
/// Refuses non-boolean values by name.
pub(crate) fn parse_trim_and_join(
    kind: &str,
    recipe: &Map<String, Value>,
) -> Result<bool, Refusal> {
    match recipe.get("trim_and_join") {
        None | Some(Value::Null) | Some(Value::Bool(true)) => Ok(true),
        Some(Value::Bool(false)) => Ok(false),
        Some(other) => Err(refuse(format!(
            "the {kind:?} recipe's 'trim_and_join' must be true or false (got {other})"
        ))),
    }
}

fn bevel(replay: &Replay, kind: &str, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    let chamfer = kind == "chamfer";
    let trim_and_join = parse_trim_and_join(kind, recipe)?;
    let mut indices: Option<Vec<i64>> = None;
    let raw_indices = optional(recipe, "edges");
    let targets = optional(recipe, "edge_targets");
    if let Some(targets) = targets {
        let (Some(Value::Array(hints)), Value::Array(targets)) = (raw_indices, targets) else {
            return Err(refuse(format!(
                "the {kind:?} recipe: a selective bevel recipe has malformed edge targets"
            )));
        };
        if hints.len() != targets.len() {
            return Err(refuse(format!(
                "the {kind:?} recipe: a selective bevel recipe has malformed edge targets"
            )));
        }
        let tolerances = local_tolerances(replay, kind)?;
        let parts = signatures(replay, kind, EDGE)?;
        let mut resolved = Vec::with_capacity(hints.len());
        for (hint, target) in hints.iter().zip(targets) {
            let found = resolve_in(&parts, "edge", hint, target, &tolerances)
                .map_err(|r| named(kind, r))?;
            resolved.push(found as i64 + 1);
        }
        indices = Some(resolved);
    } else if let Some(raw) = raw_indices {
        let Value::Array(raw) = raw else {
            return Err(refuse(format!(
                "the {kind:?} recipe's 'edges' must be a list of edge indices"
            )));
        };
        indices = Some(
            raw.iter()
                .map(|v| py_int(v, kind, "edge index"))
                .collect::<Result<_, _>>()?,
        );
    }
    let radii_value = optional(recipe, "edge_radii");
    let endpoints_value = optional(recipe, "edge_endpoints");
    // (index, (r0, r1)) and (index, anchors) in recipe order; ids are unique.
    let mut laws_in: Option<Vec<(i64, (f64, f64))>> = None;
    let mut supplied: Option<Vec<(i64, [f64; 6])>> = None;
    if let Some(radii_value) = radii_value {
        let malformed = || {
            refuse(format!(
                "the {kind:?} recipe: a variable bevel recipe has malformed endpoint laws"
            ))
        };
        let ids = indices
            .as_ref()
            .filter(|_| targets.is_some())
            .ok_or_else(malformed)?;
        let (Value::Array(radii), Some(Value::Array(ends))) = (radii_value, endpoints_value) else {
            return Err(malformed());
        };
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        if radii.len() != ids.len() || ends.len() != ids.len() || unique.len() != ids.len() {
            return Err(malformed());
        }
        // _bevel_radius_map
        let invalid = |why: &str| refuse(format!("the {kind:?} recipe: invalid edge_radii: {why}"));
        let mut laws = Vec::new();
        for (&id, pair) in ids.iter().zip(radii) {
            let Value::Array(pair) = pair else {
                return Err(invalid("malformed radius pair"));
            };
            if pair.len() != 2 {
                return Err(invalid("malformed radius pair"));
            }
            let r0 = number(&pair[0], kind, "edge radius")?;
            let r1 = number(&pair[1], kind, "edge radius")?;
            if !(r0.is_finite() && r0 > 0.0 && r1.is_finite() && r1 > 0.0) {
                return Err(invalid("endpoint radii must be finite and positive"));
            }
            laws.push((id, (r0, r1)));
        }
        if laws.is_empty() {
            return Err(invalid("no endpoint radius laws were supplied"));
        }
        let invalid = |why: &str| {
            refuse(format!(
                "the {kind:?} recipe: invalid edge_endpoints: {why}"
            ))
        };
        let mut anchors = Vec::new();
        for (&id, pair) in ids.iter().zip(ends) {
            let Value::Array(pair) = pair else {
                return Err(invalid("expected two XYZ endpoints per edge"));
            };
            let points: Vec<&Vec<Value>> = pair.iter().filter_map(Value::as_array).collect();
            if pair.len() != 2 || points.len() != 2 || points.iter().any(|p| p.len() != 3) {
                return Err(invalid("expected two XYZ endpoints per edge"));
            }
            let mut a = [0.0f64; 6];
            for (slot, v) in a.iter_mut().zip(points.iter().flat_map(|p| p.iter())) {
                *slot = number(v, kind, "edge endpoint")?;
            }
            if !a.iter().all(|c| c.is_finite()) {
                return Err(invalid("endpoint coordinates must be finite"));
            }
            anchors.push((id, a));
        }
        laws_in = Some(laws);
        supplied = Some(anchors);
    } else if endpoints_value.is_some() {
        return Err(refuse(format!(
            "the {kind:?} recipe: a bevel recipe has endpoints but no radius laws"
        )));
    }
    let size = number(need(recipe, kind, "size")?, kind, "size")?;
    if !size.is_finite() || size <= 0.0 {
        return Err(refuse(format!(
            "the {kind:?} recipe: a bevel size must be finite and positive (got {size})"
        )));
    }
    // A chamfer takes one distance per edge (OCCT BRepFilletAPI_MakeChamfer::Add(d, edge));
    // a distance that changes along an edge has no exact chamfer here.
    if chamfer && laws_in.iter().flatten().any(|(_, (r0, r1))| r0 != r1) {
        return Err(refuse(
            "the \"chamfer\" recipe: a distance that changes along an edge is not implemented \
             (one chamfer distance per edge)",
        ));
    }
    let edge_count = part_count(replay, kind, EDGE)?;
    if edge_count == 0 {
        return Err(refuse(format!(
            "the {kind:?} recipe: the shape has no edges to bevel"
        )));
    }
    let chosen: Vec<u64> = match &indices {
        None => (1..=edge_count as u64).collect(),
        Some(ids) => {
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            sorted.dedup();
            let bad: Vec<i64> = sorted
                .iter()
                .copied()
                .filter(|&i| i < 1 || i as u64 > edge_count as u64)
                .collect();
            if !bad.is_empty() {
                return Err(refuse(format!(
                    "the {kind:?} recipe: edge index {bad:?} out of range; this solid has {edge_count} edges numbered 1..{edge_count}"
                )));
            }
            if sorted.is_empty() {
                return Err(refuse(format!(
                    "the {kind:?} recipe: no edges were named to bevel"
                )));
            }
            sorted.into_iter().map(|i| i as u64).collect()
        }
    };
    let Some(laws_in) = laws_in else {
        let status = unsafe {
            narwhal_occt_adapter_replay_bevel(
                replay.context(),
                u32::from(chamfer),
                size,
                chosen.as_ptr(),
                chosen.len(),
                ptr::null(),
                u32::from(trim_and_join),
            )
        };
        return bevel_check(replay, status, kind);
    };
    // _set_bevel_laws
    let mut anchors: Vec<(u64, [f64; 6])> = Vec::new();
    for &(id, _) in &laws_in {
        anchors.push((id as u64, edge_ends(replay, kind, id as u64)?));
    }
    for (id, pair) in supplied.unwrap_or_default() {
        if let Some(slot) = anchors.iter_mut().find(|(i, _)| *i == id as u64) {
            slot.1 = pair;
        }
    }
    let tolerance = local_tolerances(replay, kind)?.build;
    let same = |a: &[f64], b: &[f64]| dist(a, b) <= tolerance;
    for (id, a) in &anchors {
        let actual = edge_ends(replay, kind, *id)?;
        let (c, d) = (&actual[0..3], &actual[3..6]);
        let (p, q) = (&a[0..3], &a[3..6]);
        if !((same(p, c) && same(q, d)) || (same(p, d) && same(q, c))) {
            return Err(refuse(format!(
                "the {kind:?} recipe: edge {id}: radius endpoints do not match the selected edge"
            )));
        }
    }
    let mut rows = vec![0.0f64; 9 * chosen.len()];
    let status = unsafe {
        narwhal_occt_adapter_replay_bevel_contours(
            replay.context(),
            chosen.as_ptr(),
            chosen.len(),
            rows.as_mut_ptr(),
        )
    };
    replay.check(status, kind)?;
    // One (r0, r1) per chosen edge, oriented to its contour.
    let mut laws: Vec<f64> = Vec::with_capacity(2 * chosen.len());
    let mut assigned: Vec<(i64, (f64, f64))> = Vec::new();
    for (k, &i) in chosen.iter().enumerate() {
        let row = &rows[9 * k..9 * k + 9];
        let contour = row[0] as i64;
        if contour <= 0 {
            return Err(refuse(format!(
                "the {kind:?} recipe: edge {i} has no fillet contour"
            )));
        }
        let (mut r0, mut r1) = laws_in
            .iter()
            .find(|(id, _)| *id as u64 == i)
            .map_or((size, size), |(_, r)| *r);
        let ends = anchors
            .iter()
            .find(|(id, _)| *id == i)
            .map_or([0.0; 6], |(_, a)| *a);
        if r0 != r1 && contour_reversed(kind, row, &ends, i, tolerance)? {
            std::mem::swap(&mut r0, &mut r1);
        }
        if let Some((_, law)) = assigned.iter().find(|(c, _)| *c == contour) {
            if *law != (r0, r1) {
                return Err(refuse(format!(
                    "the {kind:?} recipe: edge {i}: conflicting radius laws on one tangent contour"
                )));
            }
        } else {
            assigned.push((contour, (r0, r1)));
        }
        laws.extend([r0, r1]);
    }
    let status = unsafe {
        narwhal_occt_adapter_replay_bevel(
            replay.context(),
            u32::from(chamfer),
            size,
            chosen.as_ptr(),
            chosen.len(),
            laws.as_ptr(),
            u32::from(trim_and_join),
        )
    };
    bevel_check(replay, status, kind)
}

/// The adapter reports a built but invalid or open bevel as a policy refusal; name it, as
/// the retired Python `bevel_edges` did, instead of a bare kernel failure.
fn bevel_check(replay: &Replay, status: i32, kind: &str) -> Result<(), Refusal> {
    if crate::adapter_error(status) == crate::ERROR_POLICY_REFUSED {
        return Err(refuse(format!(
            "the {kind:?} recipe: the beveled result is invalid or not airtight"
        )));
    }
    replay.check(status, kind)
}

/// `occt_backend._bevel_contour_reversed` on one queried contour row.
fn contour_reversed(
    kind: &str,
    row: &[f64],
    anchors: &[f64; 6],
    index: u64,
    tolerance: f64,
) -> Result<bool, Refusal> {
    let closed = || {
        refuse(format!(
            "the {kind:?} recipe: edge {index}: independent endpoints on a closed contour are unsupported"
        ))
    };
    match row[1] as i64 {
        0 => {}
        1 => return Err(closed()),
        _ => {
            return Err(refuse(format!(
                "the {kind:?} recipe: edge {index}: the fillet contour could not be queried"
            )))
        }
    }
    let (a, b) = (&anchors[0..3], &anchors[3..6]);
    let (c, d) = (&row[3..6], &row[6..9]);
    if dist(c, d) <= tolerance {
        return Err(closed());
    }
    if row[2] as i64 != 1 {
        return Err(refuse(format!(
            "the {kind:?} recipe: edge {index}: multi-edge tangent contour endpoints are unsupported"
        )));
    }
    if dist(a, c) <= tolerance && dist(b, d) <= tolerance {
        return Ok(false);
    }
    if dist(a, d) <= tolerance && dist(b, c) <= tolerance {
        return Ok(true);
    }
    Err(refuse(format!(
        "the {kind:?} recipe: edge {index}: fillet contour endpoints differ from selected edge"
    )))
}

struct SessionHandle(u64);

impl Drop for SessionHandle {
    fn drop(&mut self) {
        let _ = crate::narwhal_geometry_core_edit_session_release(self.0);
    }
}

/// `native_geometry.move_component(..., live=False)` in process: import an edit session
/// from the operand's BinTools bytes, move once in COMMIT mode, release.
fn native_move(
    bytes: &[u8],
    component: u32,
    index: u64,
    vector: [f64; 3],
) -> Result<Vec<u8>, Refusal> {
    let failed = |code: i64, what: &str| Refusal {
        code: if code == crate::recipe::ERROR_RECIPE_REFUSED || code >= 0 {
            crate::ERROR_UNEXPECTED_FAILURE
        } else {
            code
        },
        detail: format!(
            "native replay of the \"local_move\" recipe failed: {what} (status {code})"
        ),
    };
    let mut handle = 0u64;
    let status = unsafe {
        crate::narwhal_geometry_core_edit_session_import(bytes.as_ptr(), bytes.len(), &mut handle)
    };
    if status != 0 || handle == 0 {
        return Err(failed(
            i64::from(status),
            "native session import refused or failed",
        ));
    }
    let session = SessionHandle(handle);
    let [dx, dy, dz] = vector;
    let mut certificate = NarwhalLocalMoveCertificateV3::default();
    let required = unsafe {
        crate::narwhal_geometry_core_edit_session_move_mode(
            session.0,
            VALIDATION_COMMIT,
            component,
            index,
            dx,
            dy,
            dz,
            ptr::null_mut(),
            0,
            &mut certificate,
        )
    };
    if required < 0 {
        let code = if certificate.status < 0 {
            i64::from(certificate.status)
        } else {
            required
        };
        return Err(failed(code, "native local move refused or failed"));
    }
    if required == 0 || required as usize > MAX_BUFFER_BYTES {
        return Err(failed(required, "invalid native output size"));
    }
    let mut out = vec![0u8; required as usize];
    let mut certificate = NarwhalLocalMoveCertificateV3::default();
    let written = unsafe {
        crate::narwhal_geometry_core_edit_session_move_mode(
            session.0,
            VALIDATION_COMMIT,
            component,
            index,
            dx,
            dy,
            dz,
            out.as_mut_ptr(),
            out.len(),
            &mut certificate,
        )
    };
    if written != required {
        return Err(failed(written, "native output size changed"));
    }
    if certificate.status != 0 {
        return Err(failed(
            i64::from(certificate.status),
            "native certificate reported failure",
        ));
    }
    Ok(out)
}

fn local_move(replay: &Replay, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    let kind = "local_move";
    let component = need(recipe, kind, "component")?;
    let hint = need(recipe, kind, "index")?;
    let target = need(recipe, kind, "target")?;
    let tolerances = local_tolerances(replay, kind)?;
    let well_formed = target
        .as_object()
        .and_then(|t| t.get("component"))
        .is_some_and(|c| py_eq(c, component));
    if !well_formed {
        return Err(refuse(
            "the \"local_move\" recipe: local move refused: persisted target signature is missing or malformed",
        ));
    }
    let Some(code) = component.as_str().and_then(component_code) else {
        return Err(refuse(format!(
            "the \"local_move\" recipe's component {component} is not one of face, edge, vertex"
        )));
    };
    let name = component.as_str().unwrap_or_default();
    let parts = signatures(replay, kind, code)?;
    let resolved =
        resolve_in(&parts, name, hint, target, &tolerances).map_err(|r| named(kind, r))? as u64 + 1;
    let vector = need(recipe, kind, "vector")?;
    let items = vector
        .as_array()
        .filter(|v| v.len() >= 3)
        .ok_or_else(|| refuse("the \"local_move\" recipe's 'vector' must hold 3 numbers"))?;
    let mut v = [0.0f64; 3];
    for (slot, item) in v.iter_mut().zip(items) {
        *slot = match item {
            Value::Bool(b) => f64::from(u8::from(*b)),
            other => number(other, kind, "vector")?,
        };
    }
    let mut required = 0usize;
    let status =
        unsafe { narwhal_occt_adapter_replay_bevel_take_bytes(replay.context(), &mut required) };
    let bytes = take_text(replay, kind, status, required)?;
    let moved = native_move(&bytes, code, resolved, v)?;
    replay.check(
        unsafe { narwhal_occt_adapter_replay_bevel_pop(replay.context()) },
        kind,
    )?;
    let status =
        unsafe { narwhal_occt_adapter_replay_bytes(replay.context(), moved.as_ptr(), moved.len()) };
    replay.check(status, kind)
}

struct BrepBuild(*mut c_void);

impl Drop for BrepBuild {
    fn drop(&mut self) {
        unsafe { narwhal_occt_adapter_brep_data_free(self.0) };
    }
}

fn brep_refuse(what: impl std::fmt::Display) -> Refusal {
    refuse(format!("the \"brep_data\" recipe: {what}"))
}

fn brep_f64(v: &Value, what: &str) -> Result<f64, Refusal> {
    match v {
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| brep_refuse(format!("{what} is not a number"))),
        Value::Bool(b) => Ok(f64::from(u8::from(*b))),
        _ => Err(brep_refuse(format!("{what} is not a number"))),
    }
}

fn brep_floats(v: Option<&Value>, what: &str) -> Result<Vec<f64>, Refusal> {
    v.and_then(Value::as_array)
        .ok_or_else(|| brep_refuse(format!("{what} must be a list")))?
        .iter()
        .map(|x| brep_f64(x, what))
        .collect()
}

fn brep_point(v: &Value, what: &str) -> Result<[f64; 3], Refusal> {
    let p = v
        .as_array()
        .filter(|p| p.len() >= 3)
        .ok_or_else(|| brep_refuse(format!("{what} must be XYZ points")))?;
    Ok([
        brep_f64(&p[0], what)?,
        brep_f64(&p[1], what)?,
        brep_f64(&p[2], what)?,
    ])
}

fn brep_degree(v: Option<&Value>, what: &str) -> Result<i32, Refusal> {
    let value = v.ok_or_else(|| brep_refuse(format!("missing '{what}'")))?;
    let d = py_int(value, "brep_data", what)?;
    i32::try_from(d).map_err(|_| brep_refuse(format!("{what} is out of range")))
}

fn knots(v: Option<&Value>, what: &str) -> Result<(Vec<f64>, Vec<i32>), Refusal> {
    let flat = brep_floats(v, what)?;
    knot_arrays(&flat).map_err(|r| brep_refuse(r.detail))
}

/// Python's float `sum()` (3.12+: Neumaier-compensated), so a tolerance comparison decides
/// exactly as `occt_backend._curve_within` did.
fn py_fsum(values: impl IntoIterator<Item = f64>) -> f64 {
    let (mut s, mut c) = (0.0f64, 0.0f64);
    for x in values {
        let t = s + x;
        if s.abs() >= x.abs() {
            c += (s - t) + x;
        } else {
            c += (x - t) + s;
        }
        s = t;
    }
    if c != 0.0 && c.is_finite() {
        s + c
    } else {
        s
    }
}

/// True when every pole lies in an axis box whose diagonal is below `tol`. Weights are
/// positive, so a NURBS curve stays inside its poles' convex hull: such a curve is a point
/// at `tol` (`_curve_within`).
fn curve_within(poles: &[[f64; 3]], tol: f64) -> bool {
    let extent = |k: usize| {
        let lo = poles.iter().map(|p| p[k]).fold(f64::INFINITY, f64::min);
        let hi = poles.iter().map(|p| p[k]).fold(f64::NEG_INFINITY, f64::max);
        (hi - lo) * (hi - lo)
    };
    py_fsum((0..3).map(extent)) < tol * tol
}

/// One edge as serialized: EUCLIDEAN poles, weights, rhino3dm's flat knots, degree.
#[derive(Clone)]
struct BrepCurve {
    poles: Vec<[f64; 3]>,
    weights: Vec<f64>,
    knots: Vec<f64>,
    degree: i32,
    periodic: bool,
}

/// `curve` with an end piece that is a point (its poles inside a box below `tol`) cut off
/// at the full-multiplicity knot where it meets the rest; the remaining span is unchanged
/// pole for pole. None when nothing was cut (`_without_degenerate_ends`).
fn without_degenerate_ends(curve: &BrepCurve, tol: f64) -> Option<BrepCurve> {
    if curve.periodic {
        return None;
    }
    let deg = usize::try_from(curve.degree).unwrap_or(0);
    let (mut poles, mut weights, mut knots) = (
        curve.poles.clone(),
        curve.weights.clone(),
        curve.knots.clone(),
    );
    let mut cut = true;
    while cut {
        cut = false;
        // a break of multiplicity `deg` at knots[m .. m + deg] passes through poles[m]
        for m in 1..poles.len().saturating_sub(1) {
            if m + deg > knots.len() || deg == 0 || knots[m..m + deg].iter().any(|k| *k != knots[m])
            {
                continue;
            }
            if curve_within(&poles[m..], tol) {
                poles.truncate(m + 1);
                weights.truncate(m + 1);
                knots.truncate(m + deg);
            } else if curve_within(&poles[..=m], tol) {
                poles.drain(..m);
                weights.drain(..m.min(weights.len()));
                knots.drain(..m);
            } else {
                continue;
            }
            cut = true;
            break;
        }
    }
    (poles.len() != curve.poles.len()).then(|| BrepCurve {
        poles,
        weights,
        knots,
        ..curve.clone()
    })
}

/// True when the collapse pass would change this edge (`_collapsible`).
fn collapsible(curve: &BrepCurve, tol: f64) -> bool {
    curve_within(&curve.poles, tol) || without_degenerate_ends(curve, tol).is_some()
}

fn brep_curve(i: usize, edge: &Value) -> Result<BrepCurve, Refusal> {
    let edge = edge
        .as_object()
        .ok_or_else(|| brep_refuse(format!("edge {i} is not a curve dict")))?;
    let poles: Vec<[f64; 3]> = edge
        .get("poles")
        .and_then(Value::as_array)
        .ok_or_else(|| brep_refuse(format!("edge {i} has no poles")))?
        .iter()
        .map(|p| brep_point(p, "an edge pole"))
        .collect::<Result<_, _>>()?;
    // `d.get("weights") or [1.0] * n`, then zip(poles, weights).
    let weights = match edge.get("weights") {
        Some(w) if truthy(Some(w), false) => brep_floats(Some(w), "edge weights")?,
        _ => vec![1.0; poles.len()],
    };
    if weights.len() < poles.len() || poles.is_empty() {
        return Err(brep_refuse(format!(
            "edge {i} has fewer weights than poles; refused rather than guessed"
        )));
    }
    Ok(BrepCurve {
        knots: brep_floats(edge.get("knots"), "edge knots")?,
        degree: brep_degree(edge.get("degree"), "degree")?,
        periodic: truthy(edge.get("periodic"), false),
        poles,
        weights,
    })
}

/// How one brep_data build ended.
struct BrepOutcome {
    airtight: bool,
    collapsed: usize,
}

/// `occt_backend.shape_from_brep_data` (sew tolerance default 1e-6), one build pushed on
/// the replay stack. `collapse` treats every edge whose whole curve lies inside a box below
/// `tolerance` as the point it is, and first cuts point-sized end pieces off the others.
fn brep_data_build(
    replay: &Replay,
    data: &Map<String, Value>,
    tolerance: f64,
    analytic_tolerance: f64,
    collapse: bool,
) -> Result<BrepOutcome, Refusal> {
    let edges = data
        .get("edges")
        .ok_or_else(|| refuse("the \"brep_data\" recipe is missing 'edges'"))?
        .as_array()
        .ok_or_else(|| brep_refuse("'edges' must be a list"))?;
    let faces = data
        .get("faces")
        .ok_or_else(|| refuse("the \"brep_data\" recipe is missing 'faces'"))?
        .as_array()
        .ok_or_else(|| brep_refuse("'faces' must be a list"))?;
    let build = BrepBuild(unsafe { narwhal_occt_adapter_brep_data_new(tolerance) });
    if build.0.is_null() {
        return Err(Refusal {
            code: crate::ERROR_UNEXPECTED_FAILURE,
            detail: "native brep_data context allocation failed".into(),
        });
    }
    // built[i]: the adapter's index of edge i, None for an edge collapsed to a point.
    let mut built: Vec<Option<u64>> = Vec::with_capacity(edges.len());
    let mut collapsed = 0usize;
    for (i, edge) in edges.iter().enumerate() {
        let mut curve = brep_curve(i, edge)?;
        if collapse {
            if let Some(cut) = without_degenerate_ends(&curve, tolerance) {
                curve = cut;
            }
            if curve_within(&curve.poles, tolerance) {
                built.push(None);
                collapsed += 1;
                continue;
            }
        }
        let (k, m) = knot_arrays(&curve.knots).map_err(|r| brep_refuse(r.detail))?;
        let flat: Vec<f64> = curve.poles.iter().flatten().copied().collect();
        let status = unsafe {
            narwhal_occt_adapter_brep_data_edge(
                build.0,
                flat.as_ptr(),
                curve.weights.as_ptr(),
                curve.poles.len(),
                k.as_ptr(),
                m.as_ptr(),
                k.len(),
                curve.degree,
            )
        };
        replay.check(status, &format!("brep_data edge {i}"))?;
        built.push(Some(built.iter().flatten().count() as u64));
    }
    for (fi, face) in faces.iter().enumerate() {
        let face = face
            .as_object()
            .ok_or_else(|| brep_refuse(format!("face {fi} is not a dict")))?;
        let surface = face
            .get("surface")
            .and_then(Value::as_object)
            .ok_or_else(|| brep_refuse(format!("face {fi} has no surface")))?;
        let rows = surface
            .get("poles")
            .and_then(Value::as_array)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| brep_refuse(format!("face {fi} has no poles")))?;
        let wrows = surface
            .get("weights")
            .and_then(Value::as_array)
            .ok_or_else(|| brep_refuse(format!("face {fi} has no weights")))?;
        let cv = rows[0].as_array().map_or(0, Vec::len);
        if cv == 0 || wrows.len() != rows.len() {
            return Err(brep_refuse(format!("face {fi} has a malformed pole grid")));
        }
        let mut poles = Vec::with_capacity(rows.len() * cv * 3);
        let mut weights = Vec::with_capacity(rows.len() * cv);
        for (row, wrow) in rows.iter().zip(wrows) {
            let (Some(row), Some(wrow)) = (row.as_array(), wrow.as_array()) else {
                return Err(brep_refuse(format!("face {fi} has a malformed pole grid")));
            };
            if row.len() != cv || wrow.len() != cv {
                return Err(brep_refuse(format!(
                    "face {fi} has a ragged pole grid; refused rather than guessed"
                )));
            }
            for (p, w) in row.iter().zip(wrow) {
                poles.extend(brep_point(p, "a surface pole")?);
                weights.push(brep_f64(w, "a surface weight")?);
            }
        }
        let (ku, mu) = knots(surface.get("knots_u"), "knots_u")?;
        let (kv, mv) = knots(surface.get("knots_v"), "knots_v")?;
        let degree_u = brep_degree(surface.get("degree_u"), "degree_u")?;
        let degree_v = brep_degree(surface.get("degree_v"), "degree_v")?;
        let loops = face
            .get("loops")
            .and_then(Value::as_array)
            .ok_or_else(|| brep_refuse(format!("face {fi} has no loop list")))?;
        let mut trims: Vec<u64> = Vec::new();
        let mut sizes: Vec<usize> = Vec::new();
        let mut outer: Vec<u32> = Vec::new();
        for lp in loops {
            let lp = lp
                .as_object()
                .ok_or_else(|| brep_refuse(format!("face {fi} has a malformed loop")))?;
            let list = lp
                .get("trims")
                .and_then(Value::as_array)
                .ok_or_else(|| brep_refuse(format!("face {fi} has a loop without trims")))?;
            let flag = lp
                .get("outer")
                .ok_or_else(|| brep_refuse(format!("face {fi} has a loop without 'outer'")))?;
            let is_outer = truthy(Some(flag), false);
            let mut count = 0usize;
            for trim in list {
                let pair = trim
                    .as_array()
                    .filter(|t| t.len() == 2)
                    .ok_or_else(|| brep_refuse(format!("face {fi} has a malformed trim")))?;
                let ei = match &pair[0] {
                    Value::Number(n) if n.as_i64().is_some() => n.as_i64().unwrap_or(-1),
                    _ => {
                        return Err(brep_refuse(format!(
                            "face {fi} has a trim whose edge index is not an integer"
                        )))
                    }
                };
                if ei < 0 {
                    continue; // a singular trim (a pole)
                }
                let Some(slot) = built.get(ei as usize) else {
                    return Err(brep_refuse(format!(
                        "face {fi} could not be built: trim edge {ei} is out of range"
                    )));
                };
                let Some(index) = slot else {
                    continue; // an edge collapsed to a point
                };
                trims.push(*index);
                trims.push(u64::from(truthy(Some(&pair[1]), false)));
                count += 1;
            }
            if count == 0 {
                if is_outer {
                    return Err(brep_refuse(format!(
                        "face {fi}'s outer loop is smaller than the tolerance"
                    )));
                }
                continue; // a hole made only of poles and points bounds nothing
            }
            sizes.push(count);
            outer.push(u32::from(is_outer));
        }
        if sizes.is_empty() {
            return Err(brep_refuse(format!("face {fi} has no loop")));
        }
        let reversed = u32::from(truthy(face.get("reversed"), false));
        let status = unsafe {
            narwhal_occt_adapter_brep_data_face(
                build.0,
                poles.as_ptr(),
                weights.as_ptr(),
                rows.len(),
                cv,
                ku.as_ptr(),
                mu.as_ptr(),
                ku.len(),
                kv.as_ptr(),
                mv.as_ptr(),
                kv.len(),
                degree_u,
                degree_v,
                analytic_tolerance,
                trims.as_ptr(),
                sizes.as_ptr(),
                outer.as_ptr(),
                sizes.len(),
                reversed,
            )
        };
        replay.check(status, &format!("brep_data face {fi}"))?;
    }
    if faces.is_empty() {
        return Err(brep_refuse("the brep has no faces"));
    }
    let mut airtight = 0i32;
    let status =
        unsafe { narwhal_occt_adapter_brep_data_finish(build.0, replay.context(), &mut airtight) };
    replay.check(status, "brep_data")?;
    Ok(BrepOutcome {
        airtight: airtight == 1,
        collapsed,
    })
}

/// The `brep_data` recipe: one build at the recipe's `tolerance` (default 1e-6).
fn brep_data(replay: &Replay, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    let data = need(recipe, "brep_data", "data")?
        .as_object()
        .ok_or_else(|| brep_refuse("'data' must be a dict of edges and faces"))?;
    let tolerance = match recipe.get("tolerance") {
        None => 1e-6,
        Some(v) => brep_f64(v, "tolerance")?,
    };
    brep_data_build(replay, data, tolerance, ANALYTIC_RECOGNITION_TOL, false).map(|_| ())
}

/// A finished foreign-brep conversion: exact BinTools bytes and its report.
pub struct BrepConversion {
    pub bytes: Vec<u8>,
    pub airtight: bool,
    pub collapsed_edges: usize,
}

fn convert_once(
    data: &Map<String, Value>,
    tolerance: f64,
    analytic_tolerance: f64,
    collapse: bool,
) -> Result<BrepConversion, Refusal> {
    let replay = Replay::new(false)?;
    let outcome = brep_data_build(&replay, data, tolerance, analytic_tolerance, collapse)?;
    Ok(BrepConversion {
        bytes: crate::recipe::serialize_top(&replay)?,
        airtight: outcome.airtight,
        collapsed_edges: outcome.collapsed,
    })
}

/// `occt_backend.shape_from_brep_data`: build a foreign B-Rep (`bridge.brep_data`'s edges,
/// faces and loops) at `tolerance`. Sub-tolerance edges are collapsed only when the brep
/// cannot be built airtight with them: the collapsed build is kept only if the plain one
/// failed or it is airtight; when both fail the plain build's refusal is reported.
pub fn shape_from_brep_data(
    json: &[u8],
    tolerance: f64,
    analytic_tolerance: f64,
) -> Result<BrepConversion, Refusal> {
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the brep data is not valid JSON: {e}")))?;
    let data = value
        .as_object()
        .ok_or_else(|| brep_refuse("'data' must be a dict of edges and faces"))?;
    let any_collapsible = || -> Result<bool, Refusal> {
        let edges = data
            .get("edges")
            .and_then(Value::as_array)
            .ok_or_else(|| brep_refuse("'edges' must be a list"))?;
        for (i, edge) in edges.iter().enumerate() {
            if collapsible(&brep_curve(i, edge)?, tolerance) {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let (plain, failed) = match convert_once(data, tolerance, analytic_tolerance, false) {
        Err(e) => {
            if !any_collapsible()? {
                return Err(e);
            }
            (None, Some(e))
        }
        Ok(first) => {
            if first.airtight || !any_collapsible()? {
                return Ok(first);
            }
            (Some(first), None)
        }
    };
    match (
        convert_once(data, tolerance, analytic_tolerance, true),
        plain,
        failed,
    ) {
        (Ok(second), _, Some(_)) => Ok(second),
        (Ok(second), Some(_), None) if second.airtight => Ok(second),
        (Ok(_), Some(first), None) | (Err(_), Some(first), _) => Ok(first),
        (Err(_), None, Some(e)) => Err(e),
        (_, None, None) => unreachable!("one of the plain build or its refusal exists"),
    }
}

type CachedConversion = (Vec<u8>, Result<BrepConversion, Refusal>);
/// The last conversion, kept between the size probe and the copy of a two-pass call.
static LAST_CONVERSION: std::sync::Mutex<Option<CachedConversion>> = std::sync::Mutex::new(None);

/// `occt_backend.shape_from_brep_data`: a foreign B-Rep (UTF-8 JSON of
/// `{"edges": [curve...], "faces": [{"surface", "reversed", "loops"}...]}`, the shape
/// `bridge.brep_data` serializes) converted at the file's `tolerance`, each face's NURBS
/// recognised as the analytic surface it is within `analytic_tolerance`.
///
/// Returns the BinTools byte count (> 0), copying the bytes only when `capacity` holds
/// them; a smaller `capacity` keeps the result for an immediate second call with the same
/// input. `report[0]` = 1.0 when the result is the solid checked airtight here,
/// `report[1]` = edges collapsed to a point. On failure a negative error and a
/// NUL-terminated `detail` message.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` bytes,
/// `report` writable for 2 f64s, `detail` writable for `detail_capacity` bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_shape_from_brep_data_v1(
    input: *const u8,
    input_length: usize,
    tolerance: f64,
    analytic_tolerance: f64,
    output: *mut u8,
    capacity: usize,
    report: *mut f64,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        write_detail(detail, detail_capacity, "");
        if input_length == 0
            || !span_metadata_is_valid(input, input_length)
            || !span_metadata_is_valid(report.cast_const(), 2)
            || !crate::output_metadata_is_valid(output, capacity)
            || !tolerance.is_finite()
            || tolerance <= 0.0
            || !analytic_tolerance.is_finite()
            || analytic_tolerance <= 0.0
        {
            return ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        let mut key = json.to_vec();
        key.extend_from_slice(&tolerance.to_le_bytes());
        key.extend_from_slice(&analytic_tolerance.to_le_bytes());
        let mut last = match LAST_CONVERSION.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !matches!(&*last, Some((cached, _)) if *cached == key) {
            *last = Some((
                key,
                shape_from_brep_data(json, tolerance, analytic_tolerance),
            ));
        }
        let Some((_, result)) = &*last else {
            return ERROR_UNEXPECTED_FAILURE;
        };
        match result {
            Err(refusal) => {
                write_detail(detail, detail_capacity, &refusal.detail);
                let code = refusal.code;
                *last = None;
                code
            }
            Ok(done) if done.bytes.len() > MAX_BUFFER_BYTES => {
                *last = None;
                ERROR_LIMIT_EXCEEDED
            }
            Ok(done) => {
                let n = done.bytes.len() as i64;
                unsafe {
                    report.write(f64::from(u8::from(done.airtight)));
                    report.add(1).write(done.collapsed_edges as f64);
                }
                if capacity >= done.bytes.len() {
                    unsafe {
                        ptr::copy_nonoverlapping(done.bytes.as_ptr(), output, done.bytes.len())
                    };
                    *last = None;
                }
                n
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// The operand-modifying kinds. Returns Ok(false) when `kind` is not one of them.
pub(crate) fn eval_bevel_kind(
    replay: &Replay,
    kind: &str,
    recipe: &Map<String, Value>,
    operand: &mut dyn FnMut(&Value) -> Result<(), Refusal>,
) -> Result<bool, Refusal> {
    match kind {
        "fillet" | "chamfer" => {
            operand(need(recipe, kind, "a")?)?;
            bevel(replay, kind, recipe)?;
        }
        "face" => {
            operand(need(recipe, kind, "a")?)?;
            let index = py_int(need(recipe, kind, "index")?, kind, "'index'")?;
            let count = part_count(replay, kind, FACE)?;
            if index < 1 || index as u64 > count as u64 {
                return Err(refuse(format!(
                    "the \"face\" recipe: face index {index} out of range; this shape has {count} faces numbered 1..{count}"
                )));
            }
            let status =
                unsafe { narwhal_occt_adapter_replay_face_at(replay.context(), index as u64) };
            replay.check(status, kind)?;
        }
        "local_move" => {
            operand(need(recipe, kind, "a")?)?;
            local_move(replay, recipe)?;
        }
        "brep_data" => brep_data(replay, recipe)?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn resolve_edge_targets_in(
    parts: &[Signature],
    tolerances: &Tolerances,
    hints: &[Value],
    targets: &[Value],
) -> Result<Vec<u64>, Refusal> {
    let mut resolved = Vec::with_capacity(hints.len());
    for (hint, target) in hints.iter().zip(targets) {
        let found = resolve_in(parts, "edge", hint, target, tolerances)?;
        resolved.push(found as u64 + 1);
    }
    Ok(resolved)
}

/// Distance within which a display edge and a recipe edge are the same edge (model units).
pub const DISPLAY_EDGE_MATCH_TOLERANCE: f64 = 1e-6;

/// Display edge -> recipe edge, for picking an edge on an exact solid and filleting or
/// chamfering it.
///
/// `display` is the OCCT BinTools master the host tessellated; its edges in
/// `TopExp::MapShapes` order are the display topology indices (`host_scene` reports
/// `topology_index` = map index - 1). `operand_json` is the recipe that the new `fillet` /
/// `chamfer` recipe will carry as its `'a'`. Writes, for every display edge `i`, the 1-based
/// `'edges'` id of the same edge in the replayed operand -- matched by both end vertices
/// and the curve midpoint within [`DISPLAY_EDGE_MATCH_TOLERANCE`] -- or 0 for a degenerated
/// edge or an edge with no unique match (for example a display master moved without its
/// recipe). MEASURED: for every recipe kind tested the map is the identity
/// (`id = topology_index + 1`); the matcher keeps that true if a copy or save ever reorders
/// the topology.
///
/// Returns the display edge count, writing `output` only when `capacity` holds them all, or
/// a negative error code with a NUL-terminated message in `detail`.
///
/// # Safety
///
/// `display` must be readable for `display_length` bytes, `operand_json` for
/// `operand_length` bytes, `output` writable for `capacity` `u64`s when `capacity > 0`, and
/// `detail` writable for `detail_capacity` bytes when nonzero.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_display_edge_ids_v1(
    display: *const u8,
    display_length: usize,
    operand_json: *const u8,
    operand_length: usize,
    output: *mut u64,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        if display_length == 0
            || display_length > MAX_BUFFER_BYTES
            || operand_length == 0
            || operand_length > MAX_BUFFER_BYTES
            || !span_metadata_is_valid(display, display_length)
            || !span_metadata_is_valid(operand_json, operand_length)
            || (capacity > 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        {
            return ERROR_INVALID_ARGUMENT;
        }
        let json = unsafe { std::slice::from_raw_parts(operand_json, operand_length) };
        let operand = match crate::recipe::replay_recipe(json, 0) {
            Ok(bytes) => bytes,
            Err(refusal) => {
                write_detail(detail, detail_capacity, &refusal.detail);
                return refusal.code;
            }
        };
        let mut count = 0usize;
        let mut ids = vec![0u64; 0];
        for _ in 0..2 {
            let status = unsafe {
                narwhal_occt_adapter_match_edges(
                    display,
                    display_length,
                    operand.as_ptr(),
                    operand.len(),
                    DISPLAY_EDGE_MATCH_TOLERANCE,
                    ids.as_mut_ptr(),
                    ids.len(),
                    &mut count,
                )
            };
            if status != 0 {
                return crate::adapter_error(status);
            }
            if ids.len() >= count {
                break;
            }
            ids = vec![0u64; count];
        }
        if capacity >= count && count > 0 {
            unsafe { ptr::copy_nonoverlapping(ids.as_ptr(), output, count) };
        }
        count as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Resolve persisted `edge_targets` signatures on an exact BinTools BRep into unique
/// 1-based edge indices, delegating directly to [`resolve_in`].
pub fn resolve_edge_targets_core(brep: &[u8], targets_json: &[u8]) -> Result<Vec<u64>, Refusal> {
    let parsed: Value = serde_json::from_slice(targets_json)
        .map_err(|_| refuse("edge_targets payload is not valid JSON"))?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| refuse("edge_targets payload must be a JSON object"))?;
    let (Some(Value::Array(hints)), Some(Value::Array(targets))) =
        (obj.get("hints"), obj.get("targets"))
    else {
        return Err(refuse(
            "persisted edge_targets signatures are missing or malformed",
        ));
    };
    if hints.len() != targets.len() {
        return Err(refuse(
            "persisted edge_targets signatures are missing or mismatched",
        ));
    }
    if hints.is_empty() {
        return Ok(Vec::new());
    }
    let replay = Replay::new(false)?;
    let status =
        unsafe { narwhal_occt_adapter_replay_bytes(replay.context(), brep.as_ptr(), brep.len()) };
    replay.check(status, "edge_targets")?;
    let tolerances = local_tolerances(&replay, "edge_targets")?;
    let parts = signatures(&replay, "edge_targets", EDGE)?;
    resolve_edge_targets_in(&parts, &tolerances, hints, targets)
}

#[allow(clippy::too_many_arguments)]
fn resolve_edge_targets_impl(
    brep: *const u8,
    brep_length: usize,
    targets_json: *const u8,
    targets_length: usize,
    output: *mut u64,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    write_detail(detail, detail_capacity, "");
    if brep_length == 0
        || !span_metadata_is_valid(brep, brep_length)
        || targets_length == 0
        || !span_metadata_is_valid(targets_json, targets_length)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    if brep_length > MAX_BUFFER_BYTES
        || targets_length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES / size_of::<u64>()
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if capacity == 0 {
        if !output.is_null() {
            return ERROR_INVALID_ARGUMENT;
        }
    } else {
        if !span_metadata_is_valid(output.cast_const(), capacity) {
            return ERROR_INVALID_ARGUMENT;
        }
        let out_bytes = capacity * size_of::<u64>();
        let out_ptr = output.cast::<u8>().cast_const();
        if spans_overlap(brep, brep_length, out_ptr, out_bytes)
            || spans_overlap(targets_json, targets_length, out_ptr, out_bytes)
        {
            return ERROR_INVALID_ARGUMENT;
        }
    }
    let brep_slice = unsafe { std::slice::from_raw_parts(brep, brep_length) };
    let targets_slice = unsafe { std::slice::from_raw_parts(targets_json, targets_length) };
    match resolve_edge_targets_core(brep_slice, targets_slice) {
        Err(refusal) => {
            write_detail(detail, detail_capacity, &refusal.detail);
            refusal.code
        }
        Ok(indices) => {
            if capacity >= indices.len() && !indices.is_empty() {
                unsafe { ptr::copy_nonoverlapping(indices.as_ptr(), output, indices.len()) };
            }
            indices.len() as i64
        }
    }
}

/// Resolve persisted `edge_targets` signatures on an exact OCCT BinTools BRep into unique
/// 1-based edge indices, delegating directly to [`resolve_in`].
///
/// `targets_json` is UTF-8 JSON `{"hints": [...], "targets": [...]}`. Writes 1-based edge
/// indices into `output` (`capacity` = `u64` element count). Returns the resolved count on
/// success or query (`capacity < count`), or a negative error code (`-10` for malformed or
/// unresolvable targets) with a NUL-terminated message in `detail`.
///
/// # Safety
///
/// `brep` must be readable for `brep_length` bytes; `targets_json` readable for
/// `targets_length` bytes; `output` writable for `capacity` `u64` elements when `capacity > 0`;
/// `detail` writable for `detail_capacity` bytes when `detail_capacity > 0`.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_resolve_edge_targets_v1(
    brep: *const u8,
    brep_length: usize,
    targets_json: *const u8,
    targets_length: usize,
    output: *mut u64,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        resolve_edge_targets_impl(
            brep,
            brep_length,
            targets_json,
            targets_length,
            output,
            capacity,
            detail,
            detail_capacity,
        )
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// `occt_backend.bevel_affected_edges`: every source edge (1-based, `TopExp::MapShapes`
/// order) OCCT puts in the fillet (`chamfer` 0) or chamfer (1) contours of the `count`
/// chosen edges at constant `size` -- a tangent chain grows the set. Returns the number of
/// ids; they are written sorted and unique to `output` only when `capacity` holds them all
/// (otherwise the caller retries with the returned count). Negative: an error code.
///
/// # Safety
///
/// `shape` must be readable for `shape_length` bytes, `chosen` for `count` ids, and
/// `output` writable for `capacity` ids when nonzero.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_bevel_affected_edges_v1(
    shape: *const u8,
    shape_length: usize,
    chamfer: u32,
    size: f64,
    chosen: *const u64,
    count: usize,
    output: *mut u64,
    capacity: usize,
) -> i64 {
    if shape_length == 0 || shape_length > MAX_BUFFER_BYTES || count > 1 << 20 || capacity > 1 << 20
    {
        return crate::ERROR_LIMIT_EXCEEDED;
    }
    if !crate::span_metadata_is_valid(shape, shape_length)
        || chamfer > 1
        || !(size.is_finite() && size > 0.0)
        || (count != 0 && chosen.is_null())
        || (capacity != 0 && output.is_null())
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut required = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_bevel_affected_edges(
                shape,
                shape_length,
                chamfer,
                size,
                chosen,
                count,
                output,
                capacity,
                &mut required,
            )
        };
        if status == 0 {
            required as i64
        } else {
            crate::adapter_error(status)
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

/// `[(id, flattened numbers)]` from an `[[id, value], ...]` list.
type IdValues = Vec<(u64, Vec<f64>)>;

/// `occt_backend.bevel_edge_sections`, natively: exact endpoint sections of a constant or
/// variable fillet WITHOUT building it (OCCT Simulate). Input JSON: `a` (the operand's
/// recipe), `size`, `edges` (ids, in order), optional `edge_radii` / `edge_endpoints` as
/// `[[id, value], ...]` lists. Output JSON: `{"<id>": [start_record, end_record]}` in anchor
/// order, each record `{anchor, radius, curve (exact arc), circle_center, grip_point}`.
/// Refuses closed, multi-edge and multi-surface contours rather than guessing.
#[allow(clippy::nonminimal_bool)]
pub fn bevel_sections(json: &[u8]) -> Result<String, Refusal> {
    const KIND: &str = "bevel_edge_sections";
    let fail = |why: String| refuse(format!("the {KIND:?} query: {why}"));
    let value: Value =
        serde_json::from_slice(json).map_err(|e| fail(format!("not valid JSON: {e}")))?;
    let recipe = value
        .as_object()
        .ok_or_else(|| fail("the query must be a dict".into()))?;
    let size = recipe
        .get("size")
        .and_then(Value::as_f64)
        .unwrap_or(f64::NAN);
    if !(size.is_finite() && size > 0.0) {
        return Err(fail(
            "a section-preview size must be finite and positive".into(),
        ));
    }
    let operand = recipe
        .get("a")
        .ok_or_else(|| fail("the query is missing 'a'".into()))?;
    let replay = Replay::new(false)?;
    crate::recipe::eval(&replay, operand, 0)?;
    let edge_count = part_count(&replay, KIND, EDGE)? as i64;
    let mut chosen: Vec<u64> = Vec::new();
    for v in recipe
        .get("edges")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("'edges' must be a list".into()))?
    {
        let i = v
            .as_i64()
            .filter(|i| (1..=edge_count).contains(i))
            .ok_or_else(|| {
                fail(format!(
                    "invalid bevel edge index {v}; expected 1..{edge_count}"
                ))
            })? as u64;
        if !chosen.contains(&i) {
            chosen.push(i);
        }
    }
    if chosen.is_empty() {
        return Err(fail("no edges were named for section preview".into()));
    }
    let mut anchors: Vec<[f64; 6]> = Vec::with_capacity(chosen.len());
    for &i in &chosen {
        anchors.push(edge_ends(&replay, KIND, i)?);
    }
    let slot = |i: u64| chosen.iter().position(|&c| c == i);
    let pairs = |key: &str| -> Result<Option<IdValues>, Refusal> {
        let Some(list) = recipe.get(key).filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        let mut out = Vec::new();
        for item in list
            .as_array()
            .ok_or_else(|| fail(format!("invalid {key}: expected [id, value] pairs")))?
        {
            let pair = item.as_array().filter(|p| p.len() == 2);
            let id = pair.and_then(|p| p[0].as_u64());
            let flat: Option<Vec<f64>> = pair.map(|p| {
                let mut f = Vec::new();
                let mut stack = vec![&p[1]];
                while let Some(v) = stack.pop() {
                    match v {
                        Value::Array(a) => stack.extend(a.iter().rev()),
                        other => f.push(other.as_f64().unwrap_or(f64::NAN)),
                    }
                }
                f
            });
            match (id, flat) {
                (Some(id), Some(f)) => out.push((id, f)),
                _ => return Err(fail(format!("invalid {key}: expected [id, value] pairs"))),
            }
        }
        Ok(Some(out))
    };
    // _bevel_radius_map (already validated by the Python caller): id -> (start, end).
    let mut radii: Vec<(f64, f64)> = vec![(size, size); chosen.len()];
    let given = pairs("edge_radii")?;
    let law_ids: Vec<u64> = match &given {
        None => chosen.clone(),
        Some(list) => {
            let mut ids = Vec::new();
            for (id, r) in list {
                let k = slot(*id).ok_or_else(|| {
                    fail("edge_radii names an edge outside the selected edges".into())
                })?;
                if r.len() != 2 || !r.iter().all(|v| v.is_finite() && *v > 0.0) {
                    return Err(fail(
                        "invalid edge_radii: endpoint radii must be finite and positive".into(),
                    ));
                }
                radii[k] = (r[0], r[1]);
                ids.push(*id);
            }
            ids
        }
    };
    // _set_bevel_laws: explicit anchors for the law edges, checked against the edge itself.
    let tolerance = local_tolerances(&replay, KIND)?.build;
    if let Some(list) = pairs("edge_endpoints")? {
        let mut ids: Vec<u64> = list.iter().map(|(id, _)| *id).collect();
        let mut want = law_ids.clone();
        ids.sort_unstable();
        want.sort_unstable();
        if ids != want {
            return Err(fail(
                "invalid edge_endpoints: endpoint ids must match radius-law ids".into(),
            ));
        }
        for (id, p) in list {
            if p.len() != 6 || !p.iter().all(|v| v.is_finite()) {
                return Err(fail(
                    "invalid edge_endpoints: expected two finite XYZ endpoints per edge".into(),
                ));
            }
            let k = slot(id).expect("law ids are selected edges");
            let actual = anchors[k];
            let same = |a: &[f64], b: &[f64]| dist(a, b) <= tolerance;
            let (c, d) = (&actual[0..3], &actual[3..6]);
            let (a, b) = (&p[0..3], &p[3..6]);
            if !((same(a, c) && same(b, d)) || (same(a, d) && same(b, c))) {
                return Err(fail(format!(
                    "edge {id}: radius endpoints do not match the selected edge"
                )));
            }
            anchors[k].copy_from_slice(&p);
        }
    }
    let mut rows = vec![0.0f64; 9 * chosen.len()];
    let status = unsafe {
        narwhal_occt_adapter_replay_bevel_contours(
            replay.context(),
            chosen.as_ptr(),
            chosen.len(),
            rows.as_mut_ptr(),
        )
    };
    replay.check(status, KIND)?;
    let mut laws = Vec::with_capacity(2 * chosen.len());
    let mut reversed = Vec::with_capacity(chosen.len());
    let mut assigned: Vec<(i64, (f64, f64))> = Vec::new();
    for (k, &i) in chosen.iter().enumerate() {
        let row = &rows[9 * k..9 * k + 9];
        let contour = row[0] as i64;
        if contour <= 0 {
            return Err(fail(format!("edge {i} has no fillet contour")));
        }
        let reverse = contour_reversed(KIND, row, &anchors[k], i, tolerance)?;
        let (mut r0, mut r1) = radii[k];
        if r0 != r1 && reverse {
            std::mem::swap(&mut r0, &mut r1);
        }
        match assigned.iter().find(|(c, _)| *c == contour) {
            Some((_, law)) if *law != (r0, r1) => {
                return Err(fail(format!(
                    "edge {i}: conflicting radius laws on one tangent contour"
                )))
            }
            Some(_) => {}
            None => assigned.push((contour, (r0, r1))),
        }
        laws.extend([r0, r1]);
        reversed.push(reverse);
    }
    let mut out = vec![0.0f64; 37 * chosen.len()];
    let status = unsafe {
        narwhal_occt_adapter_replay_bevel_sections(
            replay.context(),
            chosen.as_ptr(),
            chosen.len(),
            laws.as_ptr(),
            out.as_mut_ptr(),
        )
    };
    replay.check(status, KIND)?;
    let mut result = Map::new();
    for (k, &i) in chosen.iter().enumerate() {
        let row = &out[37 * k..37 * k + 37];
        match row[0] as i64 {
            0 => {}
            1 => return Err(fail(format!("edge {i} has no fillet contour"))),
            2 => {
                return Err(fail(format!(
                    "edge {i}: section preview requires one fillet surface"
                )))
            }
            _ => {
                return Err(fail(format!(
                    "edge {i}: OCCT did not supply two endpoint sections"
                )))
            }
        }
        let mut order = [0usize, 1];
        if reversed[k] {
            order.reverse();
        }
        let expected = [radii[k].0, radii[k].1];
        let mut records = Vec::new();
        for (end, &j) in order.iter().enumerate() {
            let rec = &row[1 + 18 * j..1 + 18 * j + 18];
            let anchor = &anchors[k][3 * end..3 * end + 3];
            let (radius, start, stop) = (rec[12], rec[13], rec[14]);
            if !(radius.is_finite() && radius > 0.0)
                || (radius - expected[end]).abs() > tolerance
                || !start.is_finite()
                || !stop.is_finite()
                || stop <= start
            {
                return Err(fail(format!(
                    "edge {i}: ambiguous endpoint section radius or angles"
                )));
            }
            let (center, normal) = (&rec[0..3], &rec[9..12]);
            let off: f64 = (0..3).map(|q| (anchor[q] - center[q]) * normal[q]).sum();
            if off.abs() > tolerance {
                return Err(fail(format!(
                    "edge {i}: section plane does not contain its endpoint"
                )));
            }
            records.push(json!({
                "anchor": anchor,
                "radius": radius,
                "curve": {"ctype": "arc", "center": center, "xaxis": &rec[3..6],
                          "yaxis": &rec[6..9], "normal": normal, "radius": radius,
                          "start": start, "end": stop},
                "circle_center": center,
                "grip_point": &rec[15..18],
            }));
        }
        result.insert(i.to_string(), Value::Array(records));
    }
    Ok(Value::Object(result).to_string())
}

/// What a variable fillet recipe must carry for its chosen edges (`bridge.py`'s
/// `_build_bevel_recipe`): query `{"a": operand recipe, "edges": [1-based ids]}` ->
/// `{"edge_targets": [signature, ...], "edge_endpoints": [[[x,y,z],[x,y,z]], ...]}`, aligned
/// with `edges`. Signatures are the ones [`resolve_in`] matches (`local_subobject_signature`);
/// end points are the edge's own vertices, in the operand's frame, start first.
pub fn bevel_edge_targets(json: &[u8]) -> Result<String, Refusal> {
    const KIND: &str = "bevel_edge_targets";
    let fail = |why: String| refuse(format!("the {KIND:?} query: {why}"));
    let value: Value =
        serde_json::from_slice(json).map_err(|e| fail(format!("not valid JSON: {e}")))?;
    let operand = value
        .get("a")
        .ok_or_else(|| fail("the query is missing 'a'".into()))?;
    let ids: Vec<u64> = value
        .get("edges")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("'edges' must be a list".into()))?
        .iter()
        .map(|v| v.as_u64().filter(|&i| i >= 1))
        .collect::<Option<_>>()
        .ok_or_else(|| fail("edge ids must be integers >= 1".into()))?;
    let replay = Replay::new(false)?;
    crate::recipe::eval(&replay, operand, 0)?;
    let parts = signatures(&replay, KIND, EDGE)?;
    let mut targets = Vec::with_capacity(ids.len());
    let mut ends = Vec::with_capacity(ids.len());
    for &i in &ids {
        let sig = parts
            .get(i as usize - 1)
            .ok_or_else(|| fail(format!("edge {i} is outside 1..{}", parts.len())))?;
        targets.push(
            json!({"version": 1, "component": sig.component, "type": sig.kind,
            "measure": sig.measure, "centroid": sig.centroid, "bounds": sig.bounds,
            "adjacency": sig.adjacency}),
        );
        let e = edge_ends(&replay, KIND, i)?;
        ends.push(json!([&e[0..3], &e[3..6]]));
    }
    Ok(json!({"edge_targets": targets, "edge_endpoints": ends}).to_string())
}

/// C ABI for [`bevel_edge_targets`]: two-pass (a return larger than `capacity` wrote
/// nothing). Negative: an error code, with the refusal text in `detail`.
///
/// # Safety
///
/// `input` readable for `input_length`; `output`/`detail` writable for their capacities.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_bevel_edge_targets_v1(
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    if input_length == 0 || input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return crate::ERROR_LIMIT_EXCEEDED;
    }
    if !crate::span_metadata_is_valid(input, input_length)
        || !crate::output_metadata_is_valid(output, capacity)
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match bevel_edge_targets(json) {
            Ok(text) => {
                if text.len() <= capacity && capacity != 0 {
                    unsafe { ptr::copy_nonoverlapping(text.as_ptr(), output, text.len()) };
                }
                text.len() as i64
            }
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

/// C ABI for [`bevel_sections`]: two-pass (a return larger than `capacity` wrote nothing).
/// Negative: an error code, with the refusal text in `detail`.
///
/// # Safety
///
/// `input` readable for `input_length`; `output`/`detail` writable for their capacities.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_bevel_sections_v1(
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    if input_length == 0 || input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return crate::ERROR_LIMIT_EXCEEDED;
    }
    if !crate::span_metadata_is_valid(input, input_length)
        || !crate::output_metadata_is_valid(output, capacity)
    {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let json = unsafe { std::slice::from_raw_parts(input, input_length) };
        match bevel_sections(json) {
            Ok(text) => {
                if text.len() <= capacity && capacity != 0 {
                    unsafe { ptr::copy_nonoverlapping(text.as_ptr(), output, text.len()) };
                }
                text.len() as i64
            }
            Err(refusal) => {
                crate::recipe::write_detail(detail, detail_capacity, &refusal.detail);
                refusal.code
            }
        }
    }))
    .unwrap_or(crate::ERROR_UNEXPECTED_FAILURE)
}

/// Component 4 of [`subobject_signature_json`]: `occt_backend.local_continuity_report`.
const CONTINUITY: u32 = 4;
/// Component 5: `occt_backend.edge_adjacent_face_indices` of edge `index`.
const EDGE_FACES: u32 = 5;
/// `GeomAbs_Shape` order, then the class OCCT could not read.
const CONTINUITY_NAMES: [&str; 8] = ["C0", "G1", "C1", "G2", "C2", "C3", "CN", "UNKNOWN"];

/// `occt_backend.local_subobject_signature` (components 1 face, 2 edge, 3 vertex, 1-based
/// `index` in `TopExp::MapShapes` order) or, for component 0, `_local_tolerances` -- as
/// UTF-8 JSON measured on exact BinTools bytes.
pub fn subobject_signature_json(
    brep: &[u8],
    component: u32,
    index: u64,
) -> Result<Vec<u8>, Refusal> {
    if component == EDGE_FACES {
        let mut ids = [0u64; 64];
        let mut count = 0usize;
        let mut status = unsafe {
            narwhal_occt_adapter_edge_faces(
                brep.as_ptr(),
                brep.len(),
                index,
                ids.as_mut_ptr(),
                ids.len(),
                &mut count,
            )
        };
        let mut all = ids[..count.min(ids.len())].to_vec();
        if status == 1 {
            all = vec![0u64; count];
            status = unsafe {
                narwhal_occt_adapter_edge_faces(
                    brep.as_ptr(),
                    brep.len(),
                    index,
                    all.as_mut_ptr(),
                    all.len(),
                    &mut count,
                )
            };
        }
        return match status {
            0 => serde_json::to_vec(&all).map_err(|_| refuse("edge faces could not be encoded")),
            -1 => Err(refuse(format!(
                "edge {index} is out of range; this shape has {count} edges"
            ))),
            _ => Err(refuse(format!(
                "edge faces could not read the shape ({status})"
            ))),
        };
    }
    if component == CONTINUITY {
        let mut counts = [0u64; 8];
        let status = unsafe {
            narwhal_occt_adapter_continuity_counts(brep.as_ptr(), brep.len(), counts.as_mut_ptr())
        };
        if status != 0 {
            return Err(refuse(format!(
                "continuity report could not read the shape ({status})"
            )));
        }
        let mut report = Map::new();
        for (name, n) in CONTINUITY_NAMES.iter().zip(counts) {
            if n > 0 {
                report.insert((*name).to_string(), json!(n));
            }
        }
        return serde_json::to_vec(&Value::Object(report))
            .map_err(|_| refuse("continuity report could not be encoded"));
    }
    if component > VERTEX {
        return Err(refuse(format!(
            "local move target signature: unsupported kind {component}"
        )));
    }
    let replay = Replay::new(false)?;
    let status =
        unsafe { narwhal_occt_adapter_replay_bytes(replay.context(), brep.as_ptr(), brep.len()) };
    replay.check(status, "signature")?;
    let value = if component == 0 {
        let t = local_tolerances(&replay, "signature")?;
        let mut m = [0.0f64; 11];
        let status = unsafe {
            narwhal_occt_adapter_replay_tolerance_inputs(replay.context(), m.as_mut_ptr())
        };
        replay.check(status, "signature")?;
        let coordinate = m[..6].iter().fold(1.0f64, |acc, v| acc.max(v.abs()));
        json!({"build": t.build, "sew": t.sew, "compare": t.compare, "extent": t.extent,
               "input": t.input, "ulp": ulp(coordinate)})
    } else {
        let parts = signatures(&replay, "signature", component)?;
        let name = ["", "face", "edge", "vertex"][component as usize];
        let position = usize::try_from(index).unwrap_or(0);
        let Some(part) = position.checked_sub(1).and_then(|p| parts.get(p)) else {
            return Err(refuse(format!(
                "local move target signature: {name} index {index} is outside 1..{}",
                parts.len()
            )));
        };
        json!({"version": 1, "component": part.component, "type": part.kind,
               "measure": part.measure, "centroid": part.centroid, "bounds": part.bounds,
               "adjacency": part.adjacency})
    };
    serde_json::to_vec(&value).map_err(|_| refuse("signature could not be encoded"))
}

/// The last query: (input bytes, component, index, JSON), so the fill pass reuses it.
type SignatureEntry = (Vec<u8>, u32, u64, Vec<u8>);

static LAST_SIGNATURE: std::sync::Mutex<Option<SignatureEntry>> = std::sync::Mutex::new(None);

/// Two-pass C ABI for [`subobject_signature_json`]: returns the JSON length (writing it only
/// when `capacity` holds it all), or a negative error with a NUL-terminated `detail`.
///
/// # Safety
///
/// `brep` readable for `brep_length` bytes; `output` writable for `capacity` bytes when
/// nonzero; `detail` writable for `detail_capacity` bytes when nonzero.
#[allow(clippy::too_many_arguments)]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_subobject_signature_v1(
    brep: *const u8,
    brep_length: usize,
    component: u32,
    index: u64,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        write_detail(detail, detail_capacity, "");
        if brep_length == 0 || !span_metadata_is_valid(brep, brep_length) {
            return ERROR_INVALID_ARGUMENT;
        }
        if brep_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        if capacity != 0
            && (output.is_null() || spans_overlap(brep, brep_length, output.cast_const(), capacity))
        {
            return ERROR_INVALID_ARGUMENT;
        }
        let input = unsafe { std::slice::from_raw_parts(brep, brep_length) };
        let mut cache = LAST_SIGNATURE.lock().unwrap_or_else(|e| e.into_inner());
        let hit =
            matches!(&*cache, Some((b, c, i, _)) if b == input && *c == component && *i == index);
        if !hit {
            match subobject_signature_json(input, component, index) {
                Ok(json) => *cache = Some((input.to_vec(), component, index, json)),
                Err(refusal) => {
                    write_detail(detail, detail_capacity, &refusal.detail);
                    return refusal.code;
                }
            }
        }
        let length = cache.as_ref().map_or(0, |entry| entry.3.len());
        if capacity >= length {
            if let Some((_, _, _, json)) = cache.take() {
                unsafe { ptr::copy_nonoverlapping(json.as_ptr(), output, length) };
            }
        }
        length as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {

    /// The targets and end points `bevel_edge_targets` writes make a variable fillet that
    /// replays: a box edge rounded from 0.5 to 1.5 (one more face, airtight), while the
    /// same recipe without them is refused.
    #[test]
    fn bevel_edge_targets_make_a_variable_fillet_replay() {
        use serde_json::{json, Value};
        let boxr = json!({"kind":"box","dx":10,"dy":10,"dz":10});
        let q = json!({"a": boxr, "edges": [1]}).to_string();
        let t: Value =
            serde_json::from_str(&super::bevel_edge_targets(q.as_bytes()).unwrap()).unwrap();
        assert_eq!(t["edge_targets"][0]["component"], "edge");
        let ends = &t["edge_endpoints"][0];
        let (p, q2): (Vec<f64>, Vec<f64>) = (
            serde_json::from_value(ends[0].clone()).unwrap(),
            serde_json::from_value(ends[1].clone()).unwrap(),
        );
        let len = (0..3).map(|k| (p[k] - q2[k]).dpowi(2)).sum::<f64>().sqrt();
        assert!(
            (len - 10.0).abs() < 1e-9,
            "a box edge is 10 long: {p:?} {q2:?}"
        );
        let mut rec = json!({"kind":"fillet","a": boxr, "size": 1.0, "edges": [1],
            "edge_radii": [[0.5, 1.5]], "edge_endpoints": t["edge_endpoints"]});
        assert!(crate::recipe::replay_recipe(rec.to_string().as_bytes(), 0).is_err());
        rec["edge_targets"] = t["edge_targets"].clone();
        let out = crate::recipe::replay_recipe(rec.to_string().as_bytes(), 0).expect("replays");
        assert!(!out.is_empty());
        // The law runs the right way: r0 = 0.5 at the first end point, 1.5 at the second. A
        // corner of radius r leaves its vertex r (sqrt 2 - 1) from the rounded face.
        let pts: Vec<f64> = p.iter().chain(q2.iter()).copied().collect();
        let mut d = [0.0f64; 2];
        let status = unsafe {
            crate::exact_conversion::narwhal_geometry_core_distances_v1(
                out.as_ptr(),
                out.len(),
                pts.as_ptr(),
                2,
                d.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        let k = std::f64::consts::SQRT_2 - 1.0;
        assert!(
            (d[0] - 0.5 * k).abs() < 1e-3 && (d[1] - 1.5 * k).abs() < 1e-3,
            "{d:?}"
        );
    }

    /// A chamfer with a different distance per edge replays exactly (one more planar face
    /// per edge, airtight); a distance that changes along one edge is refused by name.
    #[test]
    fn chamfer_takes_one_distance_per_edge() {
        use serde_json::{json, Value};
        let boxr = json!({"kind":"box","dx":10,"dy":10,"dz":10});
        let q = json!({"a": boxr, "edges": [1, 3]}).to_string();
        let t: Value =
            serde_json::from_str(&super::bevel_edge_targets(q.as_bytes()).unwrap()).unwrap();
        let rec = |radii: Value| {
            json!({"kind":"chamfer","a": boxr, "size": 1.0, "edges": [1, 3],
                "edge_radii": radii, "edge_endpoints": t["edge_endpoints"],
                "edge_targets": t["edge_targets"]})
            .to_string()
        };
        let out = crate::recipe::replay_recipe(rec(json!([[0.5, 0.5], [2.0, 2.0]])).as_bytes(), 0)
            .expect("per-edge distances replay");
        let same = crate::recipe::replay_recipe(rec(json!([[0.5, 0.5], [0.5, 0.5]])).as_bytes(), 0)
            .expect("equal distances replay");
        assert_ne!(out, same, "the second edge's own distance is used");
        let e = crate::recipe::replay_recipe(rec(json!([[0.5, 1.5], [2.0, 2.0]])).as_bytes(), 0)
            .unwrap_err();
        assert!(format!("{e:?}").contains("changes along an edge"), "{e:?}");
    }

    /// The reordering scenario: the SAME world edge under a different edge id and the
    /// opposite topological direction (the box turned 180 degrees about X through its
    /// centre occupies the same space). Sections must follow the world anchors, not the id
    /// or the edge's own direction.
    #[test]
    fn bevel_sections_survive_edge_reorder_and_reversal() {
        use serde_json::Value;
        let call = |q: String| -> Value {
            serde_json::from_str(&super::bevel_sections(q.as_bytes()).expect(&q)).unwrap()
        };
        let plain = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;
        // The same box built another way: the top square swept DOWN. Its edges are numbered
        // differently and its vertical edges run from z = 10 to z = 0.
        let turned = r#"{"kind":"prism","a":{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,10],[10,0,10],[10,10,10],[0,10,10],[0,0,10]]}]]},"dir":[0,0,-10],"solid":true}"#;
        let ends = |shape: &str, id: u64| -> Vec<Value> {
            let v = call(format!(r#"{{"a":{shape},"size":1,"edges":[{id}]}}"#));
            v[id.to_string()]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["anchor"].clone())
                .collect()
        };
        let close = |p: &Value, q: &Value| {
            (0..3).all(|k| (p[k].as_f64().unwrap() - q[k].as_f64().unwrap()).abs() < 1e-9)
        };
        let turned_ends: Vec<Vec<Value>> = (1..=12u64).map(|id| ends(turned, id)).collect();
        // An edge that is renumbered AND runs the other way in the turned box.
        let (p1, k, a) = (1..=12u64)
            .find_map(|p| {
                let a = ends(plain, p);
                turned_ends.iter().enumerate().find_map(|(j, e)| {
                    let k = j as u64 + 1;
                    (k != p && close(&e[0], &a[1]) && close(&e[1], &a[0]))
                        .then(|| (p, k, a.clone()))
                })
            })
            .expect("some edge must be renumbered and reversed for this test to mean anything");
        let law = |shape: &str, id: u64| {
            call(format!(
                r#"{{"a":{shape},"size":1,"edges":[{id}],"edge_radii":[[{id},[0.5,1.5]]],"edge_endpoints":[[{id},[{},{}]]]}}"#,
                a[0], a[1]
            ))[id.to_string()]
            .clone()
        };
        let (x, y) = (law(plain, p1), law(turned, k));
        for e in 0..2 {
            assert!(close(&x[e]["anchor"], &y[e]["anchor"]), "anchor {e}");
            assert!(
                close(&x[e]["circle_center"], &y[e]["circle_center"]),
                "center {e}"
            );
            assert!(close(&x[e]["grip_point"], &y[e]["grip_point"]), "grip {e}");
            assert!(
                (x[e]["radius"].as_f64().unwrap() - y[e]["radius"].as_f64().unwrap()).abs() < 1e-9
            );
        }
        assert!((x[0]["radius"].as_f64().unwrap() - 0.5).abs() < 1e-9);
    }

    #[test]
    fn bevel_sections_follow_their_anchors() {
        use serde_json::Value;
        let call = |q: String| super::bevel_sections(q.as_bytes());
        let radii = |v: &Value| -> Vec<f64> {
            v["1"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["radius"].as_f64().unwrap())
                .collect()
        };
        let boxr = r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#;
        let first: Value = serde_json::from_str(
            &call(format!(
                r#"{{"a":{boxr},"size":1,"edges":[1],"edge_radii":[[1,[0.5,1.5]]]}}"#
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(radii(&first), vec![0.5, 1.5]);
        let a0 = first["1"][0]["anchor"].clone();
        let a1 = first["1"][1]["anchor"].clone();
        // The same law given from the OTHER end: the records follow the supplied anchors.
        let flipped: Value = serde_json::from_str(
            &call(format!(
                r#"{{"a":{boxr},"size":1,"edges":[1],"edge_radii":[[1,[0.5,1.5]]],"edge_endpoints":[[1,[{a1},{a0}]]]}}"#
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(radii(&flipped), vec![0.5, 1.5]);
        assert_eq!(flipped["1"][0]["anchor"], a1);
        // Each section lies at ITS anchor (edge 1 runs along Z: compare heights).
        assert_ne!(a0[2], a1[2]);
        for v in [&first, &flipped] {
            for k in 0..2 {
                assert_eq!(
                    v["1"][k]["circle_center"][2], v["1"][k]["anchor"][2],
                    "section {k} is not at its anchor"
                );
            }
        }
        for (q, needle) in [
            (format!(r#"{{"a":{boxr},"size":1,"edges":[]}}"#), "no edges"),
            (
                format!(r#"{{"a":{boxr},"size":0,"edges":[1]}}"#),
                "finite and positive",
            ),
            (
                format!(r#"{{"a":{boxr},"size":1,"edges":[13]}}"#),
                "expected 1..12",
            ),
            (
                format!(
                    r#"{{"a":{boxr},"size":1,"edges":[1],"edge_endpoints":[[1,[[30,0,0],[30,0,10]]]]}}"#
                ),
                "do not match",
            ),
            (
                r#"{"a":{"kind":"cylinder","radius":5,"height":10},"size":0.5,"edges":[1,2,3]}"#
                    .into(),
                "closed contour",
            ),
        ] {
            let r = call(q.clone()).expect_err(&q);
            assert!(r.detail.contains(needle), "{q}: {}", r.detail);
        }
    }

    fn affected(shape: &[u8], chamfer: u32, size: f64, chosen: &[u64]) -> Result<Vec<u64>, i64> {
        let mut out = vec![0u64; 64];
        let n = unsafe {
            super::narwhal_geometry_core_bevel_affected_edges_v1(
                shape.as_ptr(),
                shape.len(),
                chamfer,
                size,
                chosen.as_ptr(),
                chosen.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        if n < 0 {
            return Err(n);
        }
        out.truncate(n as usize);
        Ok(out)
    }

    #[test]
    fn bevel_affected_edges_follow_tangent_chains() {
        use crate::recipe::replay_recipe;
        // MEASURED with the retired Python OCP bevel_affected_edges on the same shapes.
        let plain = replay_recipe(br#"{"kind":"box","dx":10,"dy":8,"dz":6}"#, 0).unwrap();
        assert_eq!(affected(&plain, 0, 0.5, &[3, 1]), Ok(vec![1, 3]));
        assert_eq!(affected(&plain, 0, 0.5, &[]), Ok(vec![]));
        let rounded = replay_recipe(
            br#"{"kind":"fillet","size":1.0,"edges":[1],"a":{"kind":"box","dx":10,"dy":8,"dz":6}}"#,
            0,
        )
        .unwrap();
        // edge 4 runs tangent into the round: its contour is the chain 4, 9, 13
        for chamfer in [0, 1] {
            assert_eq!(affected(&rounded, chamfer, 0.5, &[4]), Ok(vec![4, 9, 13]));
            assert_eq!(affected(&rounded, chamfer, 0.5, &[5]), Ok(vec![1, 5, 7]));
        }
        assert_eq!(
            affected(&plain, 0, 0.5, &[13]),
            Err(crate::ERROR_INVALID_ARGUMENT),
            "edge id out of range"
        );
        assert_eq!(
            affected(&plain, 0, 0.0, &[1]),
            Err(crate::ERROR_INVALID_ARGUMENT)
        );
    }

    use super::*;

    fn sig(kind: &str, measure: f64) -> Signature {
        Signature {
            component: "edge",
            kind: kind.into(),
            measure,
            centroid: [1.0, 2.0, 3.0],
            bounds: [[0.0, 0.0, 0.0], [2.0, 4.0, 6.0]],
            adjacency: json!({"face_types": ["PLANE", "PLANE"], "endpoint_valences": [3, 3]}),
            legacy: None,
        }
    }

    fn tol() -> Tolerances {
        Tolerances {
            build: 1e-7,
            sew: 4e-7,
            compare: 1e-9,
            extent: 10.0,
            input: 1e-7,
        }
    }

    fn target(measure: f64) -> Value {
        json!({"version": 1, "component": "edge", "type": "LINE", "measure": measure,
               "centroid": [1, 2, 3], "bounds": [[0, 0, 0], [2, 4, 6]],
               "adjacency": {"face_types": ["PLANE", "PLANE"], "endpoint_valences": [3, 3]}})
    }

    #[test]
    fn signature_matching_follows_python() {
        let t = tol();
        assert!(signature_matches(&sig("LINE", 10.0), &target(10.0), &t).unwrap());
        // Within 2.5e-7 relative mass, but not beyond.
        assert!(signature_matches(&sig("LINE", 10.0 + 2e-6), &target(10.0), &t).unwrap());
        assert!(!signature_matches(&sig("LINE", 10.0 + 3e-6), &target(10.0), &t).unwrap());
        assert!(!signature_matches(&sig("CIRCLE", 10.0), &target(10.0), &t).unwrap());
        let mut other = target(10.0);
        other["adjacency"]["endpoint_valences"] = json!([3, 4]);
        assert!(!signature_matches(&sig("LINE", 10.0), &other, &t).unwrap());
        let mut moved = target(10.0);
        moved["centroid"] = json!([1, 2, 3.00001]);
        assert!(!signature_matches(&sig("LINE", 10.0), &moved, &t).unwrap());
        let mut v2 = target(10.0);
        v2["version"] = json!(2);
        assert!(!signature_matches(&sig("LINE", 10.0), &v2, &t).unwrap());
        let mut text = target(10.0);
        text["measure"] = json!("10");
        assert!(signature_matches(&sig("LINE", 10.0), &text, &t).is_err());
    }

    #[test]
    fn a_target_persisted_before_404_still_matches_its_legacy_measure() {
        // A knotted extrusion face now measures 69 where builds before #404 recorded 69.795
        // with another centroid; either recognises the part, a third value does not.
        let t = tol();
        let mut part = sig("LINE", 69.0);
        part.centroid = [5.0, 2.0, 3.0];
        part.legacy = Some((69.795, [1.0, 2.0, 3.0]));
        assert!(signature_matches(&part, &target(69.795), &t).unwrap());
        let mut exact = target(69.0);
        exact["centroid"] = json!([5, 2, 3]);
        assert!(signature_matches(&part, &exact, &t).unwrap());
        // Measure and centroid must come from the SAME integration.
        assert!(!signature_matches(&part, &target(69.0), &t).unwrap());
        assert!(!signature_matches(&part, &target(69.5), &t).unwrap());
        let line = "EXTRUSION\t0 0 0 0 0 0 0 0 0 0 0 0 0 0\tLINE\t0\n";
        let faces = parse_signatures(line, FACE).unwrap();
        assert_eq!(faces[0].legacy, Some((0.0, [0.0; 3])));
        assert!(parse_signatures(line, EDGE).is_none());
        assert!(parse_signatures(&line.replacen(" 0", "", 1), FACE).is_none());
        let plain = "PLANE\t0 0 0 0 0 0 0 0 0 0\tLINE\t0\n";
        assert_eq!(parse_signatures(plain, FACE).unwrap()[0].legacy, None);
    }

    #[test]
    fn resolution_requires_exactly_one_match() {
        let t = tol();
        let parts = vec![sig("LINE", 10.0), sig("LINE", 20.0)];
        assert_eq!(
            resolve_in(&parts, "edge", &json!(7), &target(20.0), &t).unwrap(),
            1
        );
        let twins = vec![sig("LINE", 10.0), sig("LINE", 10.0)];
        let r = resolve_in(&twins, "edge", &json!(7), &target(10.0), &t).unwrap_err();
        assert!(r.detail.contains("resolved to 2 edges"), "{}", r.detail);
        assert!(resolve_in(&parts, "edge", &json!(1), &json!({"component": "face"}), &t).is_err());
    }

    #[test]
    fn tolerances_follow_python() {
        // A 10 x 10 x 10 box at the origin with OCCT's default 1e-7 tolerances.
        let m = [
            0.0, 0.0, 0.0, 10.0, 10.0, 10.0, 1e-7, 1e-7, 1e-7, 1e-7, 1e-9,
        ];
        let t = tolerances_from(&m).unwrap();
        assert_eq!(t.compare, 1e-9);
        assert_eq!(t.build, 1e-7);
        assert_eq!(t.sew, 4e-7);
        let loose = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1e-7, 1e-7, 1e-7, 1e-9];
        assert!(tolerances_from(&loose).is_err());
        assert_eq!(ulp(1.0), f64::EPSILON);
    }

    #[test]
    fn signature_text_decodes_and_sorts() {
        let h = |x: f64| format!("{:016x}", x.to_bits());
        let nums: Vec<String> = [5.0, 1.0, 2.0, 3.0, 0.0, 0.0, 0.0, 2.0, 4.0, 6.0]
            .iter()
            .map(|&x| h(x))
            .collect();
        let line = format!("LINE\t{}\tPLANE,CYLINDER\t3,2\n", nums.join(" "));
        let parsed = parse_signatures(&line, EDGE).unwrap();
        assert_eq!(parsed[0].measure, 5.0);
        assert_eq!(
            parsed[0].adjacency,
            json!({"face_types": ["CYLINDER", "PLANE"], "endpoint_valences": [2, 3]})
        );
    }

    #[test]
    fn python_equality_semantics() {
        assert!(py_eq(&json!(1), &json!(1.0)));
        assert!(py_eq(&json!(true), &json!(1)));
        assert!(!py_eq(&json!("1"), &json!(1)));
        assert!(py_eq(&json!({"a": [1, 2]}), &json!({"a": [1.0, 2]})));
    }

    #[test]
    fn parse_trim_and_join_defaults_and_refuses_non_bool() {
        let empty = Map::new();
        assert!(parse_trim_and_join("fillet", &empty).unwrap());

        let mut null_map = Map::new();
        null_map.insert("trim_and_join".into(), Value::Null);
        assert!(parse_trim_and_join("fillet", &null_map).unwrap());

        let mut true_map = Map::new();
        true_map.insert("trim_and_join".into(), Value::Bool(true));
        assert!(parse_trim_and_join("chamfer", &true_map).unwrap());

        let mut false_map = Map::new();
        false_map.insert("trim_and_join".into(), Value::Bool(false));
        assert!(!parse_trim_and_join("chamfer", &false_map).unwrap());

        let mut bad_str = Map::new();
        bad_str.insert("trim_and_join".into(), json!("no"));
        let err = parse_trim_and_join("fillet", &bad_str).unwrap_err();
        assert!(err.detail.contains("\"fillet\""), "{}", err.detail);
        assert!(err.detail.contains("'trim_and_join'"), "{}", err.detail);

        let mut bad_int = Map::new();
        bad_int.insert("trim_and_join".into(), json!(0));
        let err = parse_trim_and_join("chamfer", &bad_int).unwrap_err();
        assert!(err.detail.contains("\"chamfer\""), "{}", err.detail);
        assert!(err.detail.contains("'trim_and_join'"), "{}", err.detail);
    }

    #[test]
    fn subobject_signatures_measure_one_part_and_refuse_by_name() {
        let required = unsafe {
            crate::narwhal_geometry_core_make_box_brep(12.0, 8.0, 6.0, ptr::null_mut(), 0)
        };
        let mut brep = vec![0u8; required as usize];
        let written = unsafe {
            crate::narwhal_geometry_core_make_box_brep(
                12.0,
                8.0,
                6.0,
                brep.as_mut_ptr(),
                brep.len(),
            )
        };
        assert_eq!(written, required);
        let get = |component, index| -> Value {
            serde_json::from_slice(&subobject_signature_json(&brep, component, index).unwrap())
                .unwrap()
        };
        let face = get(FACE, 1);
        assert_eq!(face["type"], "PLANE");
        assert_eq!(face["adjacency"]["real_boundaries"], 4);
        assert_eq!(
            face["adjacency"]["edge_types"],
            json!(["LINE", "LINE", "LINE", "LINE"])
        );
        // Face 1 of a box is an 8 x 6 side: area 48, centroid on its plane.
        assert!((face["measure"].as_f64().unwrap() - 48.0).abs() < 1e-9);
        let edge = get(EDGE, 1);
        assert_eq!(
            edge["adjacency"],
            json!({"face_types": ["PLANE", "PLANE"], "endpoint_valences": [3, 3]})
        );
        assert!((edge["measure"].as_f64().unwrap() - 6.0).abs() < 1e-9);
        let vertex = get(VERTEX, 8);
        assert_eq!(vertex["adjacency"]["edge_valence"], 3);
        assert_eq!(vertex["bounds"][0], vertex["bounds"][1]);
        assert_eq!(vertex["measure"], 0.0);
        let tolerances = get(0, 0);
        assert!(tolerances["compare"].as_f64().unwrap() < tolerances["build"].as_f64().unwrap());
        assert!(tolerances["ulp"].as_f64().unwrap() > 0.0);
        let err = subobject_signature_json(&brep, EDGE, 13).unwrap_err();
        assert!(
            err.detail.contains("edge index 13 is outside 1..12"),
            "{}",
            err.detail
        );
        assert!(subobject_signature_json(&brep, FACE, 0).is_err());
        assert!(subobject_signature_json(&brep, 6, 1).is_err());
        // Box edge 1 lies between faces 1 and 3 (TopExp map order), ascending.
        let faces: Vec<u64> =
            serde_json::from_slice(&subobject_signature_json(&brep, EDGE_FACES, 1).unwrap())
                .unwrap();
        assert_eq!(faces, vec![1, 3]);
        let err = subobject_signature_json(&brep, EDGE_FACES, 13).unwrap_err();
        assert_eq!(
            err.detail,
            "edge 13 is out of range; this shape has 12 edges"
        );
        // A cylinder's seam lies twice in its lateral face's wire: it is ONE incident face.
        let cylinder =
            crate::recipe::replay_recipe(br#"{"kind":"cylinder","radius":1,"height":2}"#, 0)
                .expect("cylinder");
        let per_edge: Vec<Vec<u64>> = (1..=3)
            .map(|e| {
                serde_json::from_slice(&subobject_signature_json(&cylinder, EDGE_FACES, e).unwrap())
                    .unwrap()
            })
            .collect();
        assert_eq!(
            per_edge.iter().filter(|f| f.len() == 1).count(),
            1,
            "{per_edge:?}"
        );
        assert!(
            per_edge.iter().all(|f| f.windows(2).all(|w| w[0] < w[1])),
            "{per_edge:?}"
        );
        // A box: 12 edges, each between two planes with no stored regularity -> C0.
        let continuity: Value =
            serde_json::from_slice(&subobject_signature_json(&brep, CONTINUITY, 0).unwrap())
                .unwrap();
        assert_eq!(continuity, json!({"C0": 12}));
    }

    #[test]
    fn resolve_edge_targets_core_resolves_one_based_and_refuses_bad_targets() {
        let required = unsafe {
            crate::narwhal_geometry_core_make_box_brep(12.0, 8.0, 6.0, ptr::null_mut(), 0)
        };
        assert!(required > 0);
        let mut brep = vec![0u8; required as usize];
        let written = unsafe {
            crate::narwhal_geometry_core_make_box_brep(
                12.0,
                8.0,
                6.0,
                brep.as_mut_ptr(),
                brep.len(),
            )
        };
        assert_eq!(written, required);

        let replay = Replay::new(false).unwrap();
        let status = unsafe {
            narwhal_occt_adapter_replay_bytes(replay.context(), brep.as_ptr(), brep.len())
        };
        replay.check(status, "edge_targets").unwrap();
        let parts = signatures(&replay, "edge_targets", EDGE).unwrap();
        assert_eq!(parts.len(), 12);

        let as_target = |s: &Signature| {
            json!({
                "version": 1,
                "component": s.component,
                "type": s.kind,
                "measure": s.measure,
                "centroid": s.centroid,
                "bounds": s.bounds,
                "adjacency": s.adjacency,
            })
        };

        // Recorded edge signatures resolve to 1-based indices (ignoring stale hints).
        let payload = json!({
            "hints": [99, 99],
            "targets": [as_target(&parts[0]), as_target(&parts[11])],
        })
        .to_string();
        assert_eq!(
            resolve_edge_targets_core(&brep, payload.as_bytes()).unwrap(),
            vec![1, 12]
        );
        assert_eq!(
            resolve_edge_targets_core(&brep, br#"{"hints":[],"targets":[]}"#).unwrap(),
            Vec::<u64>::new()
        );

        // Malformed payloads and targets are refused by name.
        let err = resolve_edge_targets_core(&brep, b"{not json").unwrap_err();
        assert!(err.detail.contains("not valid JSON"), "{}", err.detail);

        let err = resolve_edge_targets_core(&brep, br#"{"hints":[1]}"#).unwrap_err();
        assert!(
            err.detail.contains("missing or malformed"),
            "{}",
            err.detail
        );

        let err =
            resolve_edge_targets_core(&brep, br#"{"hints":[1,2],"targets":[{}]}"#).unwrap_err();
        assert!(
            err.detail.contains("missing or mismatched"),
            "{}",
            err.detail
        );

        let wrong_component = json!({
            "hints": [1],
            "targets": [{"component": "face"}],
        })
        .to_string();
        let err = resolve_edge_targets_core(&brep, wrong_component.as_bytes()).unwrap_err();
        assert!(
            err.detail.contains("missing or malformed"),
            "{}",
            err.detail
        );

        // Ambiguous target (two candidate edges matching the same signature) is refused by name,
        // and a unique match resolves to its 1-based index.
        let distinct = vec![sig("LINE", 10.0), sig("LINE", 20.0)];
        assert_eq!(
            resolve_edge_targets_in(&distinct, &tol(), &[json!(99)], &[target(20.0)]).unwrap(),
            vec![2]
        );
        let twins = vec![sig("LINE", 10.0), sig("LINE", 10.0)];
        let err =
            resolve_edge_targets_in(&twins, &tol(), &[json!(1)], &[target(10.0)]).unwrap_err();
        assert!(err.detail.contains("resolved to 2 edges"), "{}", err.detail);
    }

    fn inspect(bytes: &[u8]) -> crate::NarwhalBrepInspectionV1 {
        let mut out = crate::NarwhalBrepInspectionV1::default();
        let status = unsafe {
            crate::narwhal_geometry_core_inspect_brep(bytes.as_ptr(), bytes.len(), &mut out)
        };
        assert_eq!(status, 0, "inspect_brep failed with {status}");
        out
    }

    fn edge_ids(display: &[u8], operand: &str) -> Vec<u64> {
        let call = |out: &mut [u64]| unsafe {
            narwhal_geometry_core_display_edge_ids_v1(
                display.as_ptr(),
                display.len(),
                operand.as_ptr(),
                operand.len(),
                out.as_mut_ptr(),
                out.len(),
                ptr::null_mut(),
                0,
            )
        };
        let n = call(&mut []);
        assert!(n >= 0, "display_edge_ids failed with {n}");
        let mut out = vec![u64::MAX; n as usize];
        assert_eq!(call(&mut out), n);
        out
    }

    fn replayed(json: &str) -> Vec<u8> {
        crate::recipe::replay_recipe(json.as_bytes(), 0)
            .unwrap_or_else(|r| panic!("{json}: {}", r.detail))
    }

    /// Exact one-edge bevel of a unit cube, using the same recipe replay as the host.
    fn unit_box_bevel(kind: &str) -> Vec<u8> {
        replayed(&format!(
            r#"{{"kind":"{kind}","size":0.1,"edges":[1],"a":{{"kind":"box","dx":1,"dy":1,"dz":1}}}}"#
        ))
    }

    #[test]
    fn unit_box_bevel_fillet_volume_is_analytic() {
        let facts = inspect(&unit_box_bevel("fillet"));
        // A unit-length edge loses a square of side r less a quarter disk.
        let expected = 1.0 - (1.0 - std::f64::consts::FRAC_PI_4) * 0.01;
        assert!(
            (facts.volume - expected).abs() < 1e-9,
            "fillet volume: got {}, expected {expected}",
            facts.volume
        );
        assert_eq!(
            (facts.face_count, facts.plane_faces, facts.cylinder_faces),
            (7, 6, 1)
        );
    }

    #[test]
    fn unit_box_bevel_chamfer_volume_is_analytic() {
        let facts = inspect(&unit_box_bevel("chamfer"));
        // An equal-distance chamfer loses a right triangle of legs 0.1 along the edge.
        let expected = 1.0 - 0.005;
        assert!(
            (facts.volume - expected).abs() < 1e-9,
            "chamfer volume: got {}, expected {expected}",
            facts.volume
        );
        assert_eq!((facts.face_count, facts.plane_faces), (7, 7));
    }

    fn assert_unit_bevel_airtight(kind: &str) {
        let facts = inspect(&unit_box_bevel(kind));
        assert_eq!(facts.airtight, 1, "{kind}: expected one airtight solid");
        assert_eq!(facts.valid, 1, "{kind}: invalid B-rep");
    }

    #[test]
    fn unit_box_bevel_fillet_is_airtight() {
        assert_unit_bevel_airtight("fillet");
    }

    #[test]
    fn unit_box_bevel_chamfer_is_airtight() {
        assert_unit_bevel_airtight("chamfer");
    }

    fn assert_unit_bevel_no_naked_edges(kind: &str) {
        let brep = unit_box_bevel(kind);
        let facts = inspect(&brep);
        assert!(facts.edge_count > 0, "{kind}: no inspectable edges");
        // This cube and its one-edge bevel have neither seam nor degenerate edges.
        // Query the exact B-rep's topology: each unique edge must have two distinct
        // adjacent faces. This checks naked edges independently of the airtight flag.
        for edge in 1..=facts.edge_count {
            let adjacent: Vec<u64> = serde_json::from_slice(
                &super::subobject_signature_json(&brep, super::EDGE_FACES, edge).unwrap(),
            )
            .unwrap();
            assert_eq!(
                adjacent.len(),
                2,
                "{kind}: edge {edge} has faces {adjacent:?}"
            );
            assert_ne!(adjacent[0], adjacent[1], "{kind}: edge {edge}");
        }
    }

    #[test]
    fn unit_box_bevel_fillet_has_no_naked_edges() {
        assert_unit_bevel_no_naked_edges("fillet");
    }

    #[test]
    fn unit_box_bevel_chamfer_has_no_naked_edges() {
        assert_unit_bevel_no_naked_edges("chamfer");
    }

    /// Cases the OCCT patch series (occt_patches/README.md) turns from a refusal into
    /// an exact solid. MEASURED on V8_0_1 with and without the series. Unpatched, each
    /// must stay an explicit refusal, never a wrong solid.
    const PATCH_SERIES_CASES: &[(&str, &str)] = &[
        (
            // every edge at half the box's smallest side: the 10 x 30 faces vanish
            "box_all_edges_r5",
            r#"{"kind":"fillet","a":{"kind":"box","dx":10,"dy":20,"dz":30},"size":5,"edges":[1,2,3,4,5,6,7,8,9,10,11,12]}"#,
        ),
        (
            // a 2 thick plate, every edge r1.2: top and bottom roundings overlap and
            // consume the sides (unpatched: an invalid solid with 8 free edges)
            "thin_plate_all_edges_r1_2",
            r#"{"kind":"fillet","a":{"kind":"box","dx":20,"dy":20,"dz":2},"size":1.2,"edges":[1,2,3,4,5,6,7,8,9,10,11,12]}"#,
        ),
    ];

    #[test]
    #[cfg(occt_patched)]
    fn occt_patch_series_makes_these_exact() {
        let expected = [
            // (faces, plane, cylinder, sphere, bspline, volume, relative tolerance)
            (18, 2, 8, 8, 0, 4879.79326579064, 1.0e-9),
            // the overlapping roundings are smooth walked NURBS blends, not facets
            // (their volume follows the walk's approximation tolerance: MEASURED
            // 755.79108 here, 755.79110 from BRepFilletAPI directly)
            (22, 2, 12, 0, 8, 755.7910849257945, 1.0e-6),
        ];
        for ((name, json), (faces, plane, cylinder, sphere, bspline, volume, relative)) in
            PATCH_SERIES_CASES.iter().zip(expected)
        {
            let facts = inspect(&replayed(json));
            assert_eq!(facts.valid, 1, "{name}");
            assert_eq!(facts.airtight, 1, "{name}");
            assert_eq!(facts.face_count, faces, "{name}");
            assert_eq!(facts.plane_faces, plane, "{name}");
            assert_eq!(facts.cylinder_faces, cylinder, "{name}");
            assert_eq!(facts.sphere_faces, sphere, "{name}");
            assert_eq!(facts.bspline_faces, bspline, "{name}");
            assert_eq!(facts.bezier_faces, 0, "{name}");
            assert!(
                (facts.volume - volume).abs() <= relative * volume,
                "{name}: {}",
                facts.volume
            );
        }
    }

    #[test]
    #[cfg(not(occt_patched))]
    fn unpatched_occt_refuses_the_patch_series_cases() {
        for (name, json) in PATCH_SERIES_CASES {
            let refusal = crate::recipe::replay_recipe(json.as_bytes(), 0).expect_err(name);
            assert!(!refusal.detail.is_empty(), "{name}");
        }
    }

    extern "C" {
        fn narwhal_occt_adapter_bevel_exactness(
            data: *const u8,
            length: usize,
            radius: f64,
            out: *mut f64,
        ) -> i32;
    }

    /// (max edge tolerance, [plane, cylinder, cone, sphere, torus, spline], torus radius error)
    fn bevel_exactness(bytes: &[u8], radius: f64) -> (f64, [u64; 6], f64) {
        let mut out = [0.0; 8];
        let status = unsafe {
            narwhal_occt_adapter_bevel_exactness(
                bytes.as_ptr(),
                bytes.len(),
                radius,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        let kinds = [out[1], out[2], out[3], out[4], out[5], out[6]].map(|n| n as u64);
        (out[0], kinds, out[7])
    }

    /// MEASURED (OCCT 8.0.1): OCCT has no analytic construction for a rounding or a bevel
    /// between a coaxial cylinder and cone, so it walks one: a B-spline ring whose edges
    /// carry a 4.26e-5 tolerance. canonical_walked (cpp/canonical_walked.inc, after
    /// MitCad) puts the rounding on its exact torus (at the asked radius) and the bevel on
    /// its exact cone, with exact circle edges at the confusion tolerance.
    #[test]
    fn walked_cylinder_cone_blends_come_back_analytic() {
        let union = r#"{"kind":"boolean","op":"UNION","a":{"kind":"cylinder","radius":5,"height":10},"b":{"kind":"cone","radius":5,"height":10,"xform":[1,0,0,0, 0,1,0,0, 0,0,1,10, 0,0,0,1]}}"#;
        let solid = replayed(union);
        let on_circle = edge_distances(&solid, &[[0.0, 5.0, 10.0]]);
        let joins: Vec<usize> = on_circle[0]
            .iter()
            .enumerate()
            .filter(|(_, d)| **d < 1e-9)
            .map(|(i, _)| i + 1)
            .collect();
        assert_eq!(joins.len(), 1, "{on_circle:?}");
        let edge = joins[0];
        for (kind, expected) in [
            ("fillet", [1, 1, 1, 0, 1, 0]),
            ("chamfer", [1, 1, 2, 0, 0, 0]),
        ] {
            let json = format!(r#"{{"kind":"{kind}","a":{union},"size":1,"edges":[{edge}]}}"#);
            let bytes = replayed(&json);
            let facts = inspect(&bytes);
            assert_eq!((facts.valid, facts.airtight), (1, 1), "{kind}");
            let (tolerance, kinds, radius_error) = bevel_exactness(&bytes, 1.0);
            assert_eq!(kinds, expected, "{kind}: face kinds");
            assert!(tolerance <= 1.0e-7, "{kind}: edge tolerance {tolerance:e}");
            assert!(
                radius_error <= 1.0e-12,
                "{kind}: torus radius off by {radius_error:e}"
            );
        }
    }

    /// The move fixture's two adjacent r=1 fillets. MEASURED: with MitCad patch 1521
    /// the kernel walks the second one's corner ball and leaves 1e-4 on its exact
    /// circle edges, its pole's degenerated edge and their vertices (1e-7 without it);
    /// canonical_walked brings every one back to 1e-7. (Trivially 1e-7 on the
    /// unpatched kernel; the case that can fail is the patched one.)
    #[test]
    fn adjacent_fillets_keep_confusion_tolerance() {
        let json = r#"{"kind":"fillet","a":{"kind":"fillet","a":{"kind":"box","dx":20,"dy":10,"dz":33.8393},"size":1,"edges":[4]},"size":1,"edges":[13]}"#;
        let bytes = replayed(json);
        let facts = inspect(&bytes);
        assert_eq!((facts.valid, facts.airtight), (1, 1));
        let (tolerance, kinds, _) = bevel_exactness(&bytes, 1.0);
        assert_eq!(kinds, [6, 3, 0, 1, 0, 0]);
        assert!(tolerance <= 1.0e-7, "edge tolerance {tolerance:e}");
    }

    /// `out[p][e]`: distance from point `p` to unique edge `e` (map order).
    fn edge_distances(bytes: &[u8], points: &[[f64; 3]]) -> Vec<Vec<f64>> {
        let call = |out: &mut [f64]| unsafe {
            crate::exact_conversion::narwhal_geometry_core_subshape_distances_v1(
                bytes.as_ptr(),
                bytes.len(),
                1,
                points.as_ptr().cast(),
                points.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        let m = call(&mut []) as usize;
        let mut out = vec![0.0; m * points.len()];
        assert_eq!(call(&mut out) as usize, m);
        out.chunks(m).map(<[f64]>::to_vec).collect()
    }

    fn box_edge_midpoints(dx: f64, dy: f64, dz: f64) -> Vec<[f64; 3]> {
        let mut out = Vec::new();
        for a in [0.0, 1.0] {
            for b in [0.0, 1.0] {
                out.push([dx / 2.0, a * dy, b * dz]);
                out.push([a * dx, dy / 2.0, b * dz]);
                out.push([a * dx, b * dy, dz / 2.0]);
            }
        }
        out
    }

    fn picked_midpoint(display: &[u8], index: usize, candidates: &[[f64; 3]]) -> [f64; 3] {
        let d = edge_distances(display, candidates);
        let hits: Vec<_> = (0..candidates.len())
            .filter(|&p| d[p][index] < 1e-9)
            .collect();
        assert_eq!(hits.len(), 1, "display edge {index}");
        candidates[hits[0]]
    }

    const BOX: &str = r#"{"kind":"box","dx":10,"dy":20,"dz":30}"#;

    #[test]
    fn display_edge_ids_measure_the_identity_on_replayed_masters() {
        // MEASURED: the host's display index (MapShapes on the BinTools master) and the
        // fillet's 'edges' id (MapShapes on the replayed operand) are the same edge, + 1.
        for json in [
            BOX.to_string(),
            r#"{"kind":"cylinder","radius":2,"height":5}"#.into(),
            format!(r#"{{"kind":"boolean","op":"DIFFERENCE","a":{BOX},"b":{{"kind":"cylinder","radius":2,"height":40,"xform":[[1,0,0,5],[0,1,0,10],[0,0,1,-5],[0,0,0,1]]}}}}"#),
            format!(r#"{{"kind":"fillet","a":{BOX},"size":1,"edges":[1,2]}}"#),
            r#"{"kind":"box","dx":1,"dy":2,"dz":3,"xform":[[0,-1,0,4],[1,0,0,5],[0,0,1,6],[0,0,0,1]]}"#.into(),
            r#"{"kind":"loft","style":"Normal","cap":true,"curves":[{"ctype":"circle","center":[0,0,0],"normal":[0,0,1],"radius":3},{"ctype":"circle","center":[0,0,2],"normal":[0,0,1],"radius":2},{"ctype":"circle","center":[0,0,5],"normal":[0,0,1],"radius":1}]}"#.into(),
        ] {
            let ids = edge_ids(&replayed(&json), &json);
            assert!(!ids.is_empty(), "{json}");
            for (i, id) in ids.iter().enumerate() {
                assert_eq!(*id, i as u64 + 1, "{json}: display edge {i}");
            }
        }
    }

    #[test]
    fn fillet_of_a_picked_display_edge_rounds_that_edge() {
        let display = replayed(BOX);
        let ids = edge_ids(&display, BOX);
        assert_eq!(ids.len(), 12);
        let mids = box_edge_midpoints(10.0, 20.0, 30.0);
        for (index, id) in ids.iter().enumerate() {
            let json = format!(r#"{{"kind":"fillet","a":{BOX},"size":1,"edges":[{id}]}}"#);
            let solid = replayed(&json);
            let facts = inspect(&solid);
            assert_eq!(facts.airtight, 1, "{json}");
            assert_eq!(
                (facts.face_count, facts.plane_faces, facts.cylinder_faces),
                (7, 6, 1),
                "{json}"
            );
            // The picked edge is the one that was rounded: its midpoint is no longer on the solid.
            let mid = picked_midpoint(&display, index, &mids);
            let mut gone = [0.0];
            let status = unsafe {
                crate::exact_conversion::narwhal_geometry_core_distances_v1(
                    solid.as_ptr(),
                    solid.len(),
                    mid.as_ptr(),
                    1,
                    gone.as_mut_ptr(),
                )
            };
            assert_eq!(status, 0);
            assert!(
                gone[0] > 0.25,
                "display edge {index} -> id {id}: {}",
                gone[0]
            );
            for other in mids.iter().filter(|m| **m != mid) {
                let mut kept = [0.0];
                unsafe {
                    crate::exact_conversion::narwhal_geometry_core_distances_v1(
                        solid.as_ptr(),
                        solid.len(),
                        other.as_ptr(),
                        1,
                        kept.as_mut_ptr(),
                    )
                };
                assert!(
                    kept[0] < 1e-7,
                    "display edge {index}: another edge was rounded"
                );
            }
        }
        let all: Vec<String> = ids.iter().map(u64::to_string).collect();
        let every = format!(
            r#"{{"kind":"fillet","a":{BOX},"size":1,"edges":[{}]}}"#,
            all.join(",")
        );
        let facts = inspect(&replayed(&every));
        assert_eq!(facts.airtight, 1);
        assert_eq!(
            (
                facts.face_count,
                facts.plane_faces,
                facts.cylinder_faces,
                facts.sphere_faces
            ),
            (26, 6, 12, 8)
        );
    }

    #[test]
    fn display_edge_ids_match_geometry_not_map_position() {
        // A filleted box shown, the plain box as the operand: only the 7 box edges the
        // fillet did not touch exist in both, and they sit at other map positions.
        let shown = format!(r#"{{"kind":"fillet","a":{BOX},"size":1,"edges":[1]}}"#);
        let display = replayed(&shown);
        let ids = edge_ids(&display, BOX);
        let mids = box_edge_midpoints(10.0, 20.0, 30.0);
        let on_display = edge_distances(&display, &mids);
        let on_box = edge_distances(&replayed(BOX), &mids);
        let mut matched = 0;
        for (index, id) in ids.iter().enumerate() {
            if *id == 0 {
                continue;
            }
            matched += 1;
            let p = (0..mids.len())
                .find(|&p| on_display[p][index] < 1e-9)
                .expect("box edge");
            assert!(
                on_box[p][*id as usize - 1] < 1e-9,
                "display {index} -> {id}"
            );
        }
        assert_eq!(matched, 7, "{ids:?}");
        assert!(ids
            .iter()
            .enumerate()
            .any(|(i, id)| *id != 0 && *id != i as u64 + 1));
        // A master moved away from its recipe matches nothing rather than a wrong edge.
        let moved = replayed(
            r#"{"kind":"box","dx":10,"dy":20,"dz":30,"xform":[[1,0,0,50],[0,1,0,0],[0,0,1,0],[0,0,0,1]]}"#,
        );
        assert!(edge_ids(&moved, BOX).iter().all(|id| *id == 0));
    }
}

#[cfg(test)]
mod brep_conversion_tests {
    use super::*;

    const V: [(char, [f64; 3]); 8] = [
        ('a', [0., 0., 0.]),
        ('b', [1., 0., 0.]),
        ('c', [1., 1., 0.]),
        ('d', [0., 1., 0.]),
        ('e', [0., 0., 1.]),
        ('f', [1., 0., 1.]),
        ('g', [1., 1., 1.]),
        ('h', [0., 1., 1.]),
    ];
    const FACES: [&str; 6] = ["adcb", "efgh", "abfe", "bcgf", "cdhg", "daeh"];

    fn v(n: char) -> [f64; 3] {
        V.iter().find(|(c, _)| *c == n).unwrap().1
    }

    fn line(p: [f64; 3], q: [f64; 3], knots: [f64; 2]) -> Value {
        json!({"degree": 1, "poles": [p, q], "weights": [1.0, 1.0], "knots": knots,
               "periodic": false})
    }

    /// The unit cube as raw brep data (bilinear planar faces); `micro` is inserted at the
    /// end of box edge a->b, in both faces that share it (spike/test_adopt_degenerate_edges).
    fn cube(micro: Option<Value>, skip_top: bool) -> Value {
        let mut edges: Vec<Value> = Vec::new();
        let mut index: Vec<((char, char), usize)> = Vec::new();
        let micro_index = micro.map(|m| {
            edges.push(m);
            0usize
        });
        let mut faces = Vec::new();
        for quad in FACES {
            if skip_top && quad == "efgh" {
                continue;
            }
            let q: Vec<char> = quad.chars().collect();
            let mut trims: Vec<Value> = Vec::new();
            for k in 0..4 {
                let (p, r) = (q[k], q[(k + 1) % 4]);
                let key = if p < r { (p, r) } else { (r, p) };
                let ei = match index.iter().find(|(k2, _)| *k2 == key) {
                    Some((_, i)) => *i,
                    None => {
                        edges.push(line(v(key.0), v(key.1), [0., 1.]));
                        index.push((key, edges.len() - 1));
                        edges.len() - 1
                    }
                };
                trims.push(json!([ei, (p, r) != key]));
                if let Some(mi) = micro_index {
                    if key == ('a', 'b') && r == 'b' {
                        trims.push(json!([mi, false]));
                    } else if key == ('a', 'b') && p == 'b' {
                        let at = trims.len() - 1;
                        trims.insert(at, json!([mi, true]));
                    }
                }
            }
            let (p0, p1, p2, p3) = (v(q[0]), v(q[1]), v(q[2]), v(q[3]));
            faces.push(json!({"surface": {"degree_u": 1, "degree_v": 1,
                "poles": [[p0, p3], [p1, p2]], "weights": [[1.0, 1.0], [1.0, 1.0]],
                "knots_u": [0.0, 1.0], "knots_v": [0.0, 1.0]},
                "reversed": false, "loops": [{"outer": true, "trims": trims}]}));
        }
        json!({"edges": edges, "faces": faces})
    }

    fn convert(data: &Value, tol: f64) -> Result<BrepConversion, Refusal> {
        shape_from_brep_data(data.to_string().as_bytes(), tol, ANALYTIC_RECOGNITION_TOL)
    }

    fn exact_unit_cube(done: &BrepConversion) {
        let mut facts = [0u64; 15];
        let status = unsafe {
            crate::exact_conversion::narwhal_geometry_core_shape_facts_v1(
                done.bytes.as_ptr(),
                done.bytes.len(),
                facts.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        // valid, one solid, airtight, 6 faces, all PLANE
        assert_eq!(&facts[..5], &[1, 1, 1, 6, 6], "{facts:?}");
        assert!(done.airtight);
    }

    /// The unit cube mapped to `origin + x*ex + y*ey + z*ez`: every face a bilinear patch.
    fn parallelepiped(origin: [f64; 3], ex: [f64; 3], ey: [f64; 3], ez: [f64; 3]) -> Value {
        let map = |p: [f64; 3]| -> [f64; 3] {
            std::array::from_fn(|i| origin[i] + p[0] * ex[i] + p[1] * ey[i] + p[2] * ez[i])
        };
        let mut data = cube(None, false);
        for edge in data["edges"].as_array_mut().unwrap() {
            for pole in edge["poles"].as_array_mut().unwrap() {
                let p: [f64; 3] = serde_json::from_value(pole.clone()).unwrap();
                *pole = json!(map(p));
            }
        }
        for face in data["faces"].as_array_mut().unwrap() {
            for row in face["surface"]["poles"].as_array_mut().unwrap() {
                for pole in row.as_array_mut().unwrap() {
                    let p: [f64; 3] = serde_json::from_value(pole.clone()).unwrap();
                    *pole = json!(map(p));
                }
            }
        }
        data
    }

    #[test]
    fn planar_patch_declined_at_the_tolerance_is_still_recognised_within_it() {
        // MEASURED (a sheared real brep): ConvertToAnalytical(1e-9) declines this planar
        // bilinear patch although its deviation is 2.2e-15; it accepts it at 1e-8.
        let p11 = [
            8.006_504_585_212_623,
            -0.157_852_180_202_296_55,
            2.246_371_507_755_903,
        ];
        let p12 = [
            7.717_873_715_456_456,
            -0.499_300_625_670_667_7,
            2.074_583_901_464_684,
        ];
        let p21 = [
            8.313_472_293_320_258,
            -0.294_912_098_066_711_15,
            2.261_071_200_359_463_5,
        ];
        let ex: [f64; 3] = std::array::from_fn(|i| p12[i] - p11[i]);
        let ey: [f64; 3] = std::array::from_fn(|i| p21[i] - p11[i]);
        let n = [
            ex[1] * ey[2] - ex[2] * ey[1],
            ex[2] * ey[0] - ex[0] * ey[2],
            ex[0] * ey[1] - ex[1] * ey[0],
        ];
        let done = convert(&parallelepiped(p11, ex, ey, n), 1e-6).expect("converts");
        exact_unit_cube(&done);
    }

    #[test]
    fn the_retry_never_recognises_a_patch_beyond_the_tolerance() {
        // One corner of the top face 5e-9 out of plane: a deviation between 1e-9 and the
        // 1e-8 retry, so that face must stay a B-spline (5 planes, not 6).
        let mut data = cube(None, false);
        let top = data["faces"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|f| f["surface"]["poles"][0][0] == json!(v('e')))
            .unwrap();
        top["surface"]["poles"][1][1] = json!([1.0, 1.0, 1.0 + 5e-9]);
        let done = convert(&data, 1e-6).expect("converts");
        let mut facts = [0u64; 15];
        let status = unsafe {
            crate::exact_conversion::narwhal_geometry_core_shape_facts_v1(
                done.bytes.as_ptr(),
                done.bytes.len(),
                facts.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        assert_eq!(&facts[3..5], &[6, 5], "{facts:?}");
    }

    #[test]
    fn plain_cube_converts_exactly_without_collapsing() {
        let done = convert(&cube(None, false), 1e-3).expect("converts");
        exact_unit_cube(&done);
        assert_eq!(done.collapsed_edges, 0);
    }

    #[test]
    fn zero_span_micro_edge_collapses_to_a_point() {
        let b = v('b');
        let t = 0.157_079_632_679_492_8;
        let micro = line(b, b, [t, t + 1.9e-15]);
        let done = convert(&cube(Some(micro), false), 1e-3).expect("collapsed and closed");
        exact_unit_cube(&done);
        assert_eq!(done.collapsed_edges, 1);
    }

    #[test]
    fn an_edge_longer_than_the_tolerance_is_never_collapsed() {
        // 4e-3 long at tol 1e-3: it sews open, yet it is real geometry.
        let long = line(v('b'), [1.0, 0.0, 4e-3], [0., 1.]);
        // It cannot close the cube (refused); collapsing it would have "closed" it.
        let result = convert(&cube(Some(long), false), 1e-3);
        assert!(
            result.as_ref().map_or(true, |d| d.collapsed_edges == 0),
            "{:?}",
            result.as_ref().map(|d| d.collapsed_edges)
        );
    }

    #[test]
    fn point_sized_knot_tail_is_cut_not_collapsed() {
        let mut data = cube(None, false);
        let edges = data["edges"].as_array_mut().unwrap();
        let bc = edges
            .iter()
            .position(|e| e["poles"] == json!([v('b'), v('c')]))
            .unwrap();
        let (b, c) = (v('b'), v('c'));
        edges[bc] = json!({"degree": 2, "poles": [b, [1.0, 0.5, 0.0], c, c, c],
            "weights": [1.0, 1.0, 1.0, 1.0, 1.0], "periodic": false,
            "knots": [0.0, 0.0, 1.0, 1.0, 1.0 + 1e-16, 1.0 + 2.2e-16]});
        let done = convert(&data, 1e-3).expect("the tail is cut");
        exact_unit_cube(&done);
        assert_eq!(done.collapsed_edges, 0);
    }

    #[test]
    fn open_shell_keeps_its_micro_edge_and_full_outer_loop_collapse_is_refused() {
        // A 1e-5 arc that sews apart at tol 0.01: the open box gains nothing from
        // collapsing, so the plain build is kept.
        let (k0, k1) = (63.000_004_489_731_495, 63.000_009_010_567_27);
        let short = json!({"degree": 2, "poles": [[1., 0., 0.], [1., 0., 5e-6], [1., 0., 1e-5]],
            "weights": [1.0, 1.0, 1.0], "knots": [k0, k0, k1, k1], "periodic": false});
        let open = convert(&cube(Some(short.clone()), true), 1e-2).expect("an open shell");
        assert!(!open.airtight);
        assert_eq!(open.collapsed_edges, 0);
        let closed = convert(&cube(Some(short), false), 1e-2).expect("closes when collapsed");
        exact_unit_cube(&closed);
        assert_eq!(closed.collapsed_edges, 1);
        // A whole face below the tolerance keeps its loop (the plain build is kept); its
        // collapsed build alone would lose the outer loop and is refused by name.
        let s = 5e-4;
        let corners = [[0., 0., 0.], [s, 0., 0.], [s, s, 0.], [0., s, 0.]];
        let edges: Vec<Value> = (0..4)
            .map(|i| line(corners[i], corners[(i + 1) % 4], [0., 1.]))
            .collect();
        let tiny = json!({"edges": edges,
            "faces": [{"surface": {"degree_u": 1, "degree_v": 1,
                "poles": [[corners[0], corners[3]], [corners[1], corners[2]]],
                "weights": [[1.0, 1.0], [1.0, 1.0]], "knots_u": [0.0, 1.0], "knots_v": [0.0, 1.0]},
                "reversed": false, "loops": [{"outer": true,
                    "trims": [[0, false], [1, false], [2, false], [3, false]]}]}]});
        let kept = convert(&tiny, 1e-3).expect("the tiny face converts as it is");
        assert_eq!((kept.airtight, kept.collapsed_edges), (false, 0));
        let data = tiny.as_object().unwrap();
        let err = convert_once(data, 1e-3, ANALYTIC_RECOGNITION_TOL, true)
            .err()
            .expect("refused");
        assert!(
            err.detail
                .contains("outer loop is smaller than the tolerance"),
            "{}",
            err.detail
        );
    }
}
