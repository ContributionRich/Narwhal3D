//! Native recipe-tree replay (#234 blocker A1).
//!
//! A solid's persisted recipe (`{"kind": ..., <parameters>, "xform": [16]}`, booleans
//! nesting `a`/`b`) is parsed and validated here, then executed post-order on a private
//! C++ OCCT stack that mirrors `narwhal3d/kernel/occt_backend.py::from_recipe` call for
//! call. Kinds that are not native yet are REFUSED BY NAME, never approximated.

use crate::{
    adapter_error, output_metadata_is_valid, span_metadata_is_valid, ERROR_KERNEL_FAILURE,
    ERROR_LIMIT_EXCEEDED, ERROR_UNEXPECTED_FAILURE, MAX_BUFFER_BYTES,
};
use base64::Engine as _;
use serde_json::{Map, Value};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::Mutex;

pub const CAPABILITY: u64 = 1 << 11;
/// A malformed recipe, or a kind/feature that native replay does not carry yet.
pub const ERROR_RECIPE_REFUSED: i64 = -10;
/// `occt_backend.MAX_RECIPE_DEPTH`.
pub const MAX_RECIPE_DEPTH: usize = 64;
/// `occt_backend.ANALYTIC_RECOGNITION_TOL`.
pub const ANALYTIC_RECOGNITION_TOL: f64 = 1e-9;
/// Kinds this native replay rebuilds exactly today.
pub const NATIVE_KINDS: &[&str] = &[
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
    "plane_section",
    "polyhedron",
    "prism",
    "reverse",
    "revolve",
    "shell",
    "sphere",
    "split_isocurve_piece",
    "split_piece",
    "subd_to_nurbs",
    "sweep1",
    "sweep1_closed_approx",
    "sweep1_freeform_approx",
    "sweep1_parallel",
    "thick_surface",
    "torus",
    "truncated_cone",
    "tube",
];

const ADAPTER_OK: i32 = 0;
const ADAPTER_BUFFER_TOO_SMALL: i32 = 1;

const REVERSE_REFUSAL_NULL_SHAPE: u32 = 1;
const REVERSE_REFUSAL_CLOSED_SOLID: u32 = 2;
const REVERSE_REFUSAL_CLOSED_SHELL: u32 = 3;
const REVERSE_REFUSAL_EMPTY_COMPOUND: u32 = 4;
const REVERSE_REFUSAL_UNSUPPORTED_TOPOLOGY: u32 = 5;

extern "C" {
    fn narwhal_occt_adapter_replay_new() -> *mut c_void;
    fn narwhal_occt_adapter_replay_free(context: *mut c_void);
    fn narwhal_occt_adapter_replay_set_beside_others(context: *mut c_void);
    fn narwhal_occt_adapter_replay_deferred(context: *const c_void) -> i32;
    fn narwhal_occt_adapter_replay_primitive(
        context: *mut c_void,
        kind: u32,
        params: *const f64,
        count: usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_bytes(
        context: *mut c_void,
        input: *const u8,
        length: usize,
    ) -> i32;
    fn narwhal_occt_adapter_replay_increase_degree(context: *mut c_void, degree: u32) -> i32;
    fn narwhal_occt_adapter_replay_boolean(context: *mut c_void, op: u32, merge: u32) -> i32;
    fn narwhal_occt_adapter_replay_transform(
        context: *mut c_void,
        matrix: *const f64,
        similarity: u32,
        recognise: u32,
        tolerance: f64,
    ) -> i32;
    fn narwhal_occt_adapter_replay_reverse(context: *mut c_void, reason: *mut u32) -> i32;
    fn narwhal_occt_adapter_replay_finish(
        context: *mut c_void,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// A replay failure: stable ABI code plus a human-readable, kind-naming detail.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub code: i64,
    pub detail: String,
}

pub(crate) fn refuse(detail: impl Into<String>) -> Refusal {
    Refusal {
        code: ERROR_RECIPE_REFUSED,
        detail: detail.into(),
    }
}

/// The JSON type a recipe key must carry. Python producers wrote these with `float()`,
/// `int()`, `bool()`, `str()`, lists and dicts; each variant accepts exactly the forms the
/// replay below reads and every historical save holds (see `RECIPE_SCHEMAS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyType {
    /// A finite JSON number.
    Number,
    /// A finite JSON number or null.
    NumberOrNull,
    /// A JSON integer (recipe format versions).
    Integer,
    /// A Python-truthy option flag as written: a bool, or a number (historical `solid: 0`).
    Flag,
    /// true, false or null (null = the default).
    BoolOrNull,
    /// The extrusion draft angle in degrees: a number, a bool (true = 1 degree) or null.
    Draft,
    Str,
    StrOrNull,
    List,
    ListOrNull,
    /// A JSON object: a nested operand recipe, a serialized curve or a data record.
    Dict,
    /// A JSON object, or the string `"*"`: a split signature, or the live producer's request
    /// for every piece (`split_isocurve_piece`).
    DictOrAll,
}

impl KeyType {
    fn accepts(self, value: &Value) -> bool {
        let finite = |v: &Value| v.as_f64().is_some_and(f64::is_finite);
        match self {
            KeyType::Number => finite(value),
            KeyType::NumberOrNull => value.is_null() || finite(value),
            KeyType::Integer => value.is_i64() || value.is_u64(),
            KeyType::Flag => value.is_boolean() || finite(value),
            KeyType::BoolOrNull => value.is_boolean() || value.is_null(),
            KeyType::Draft => value.is_boolean() || value.is_null() || finite(value),
            KeyType::Str => value.is_string(),
            KeyType::StrOrNull => value.is_string() || value.is_null(),
            KeyType::List => value.is_array(),
            KeyType::ListOrNull => value.is_array() || value.is_null(),
            KeyType::Dict => value.is_object(),
            KeyType::DictOrAll => value.is_object() || value.as_str() == Some("*"),
        }
    }

    fn expectation(self) -> &'static str {
        match self {
            KeyType::Number => "is not a finite number",
            KeyType::NumberOrNull => "must be a finite number or null",
            KeyType::Integer => "must be an integer",
            KeyType::Flag => "must be true or false",
            KeyType::BoolOrNull => "must be true or false",
            KeyType::Draft => "must be a draft angle in degrees",
            KeyType::Str => "must be a string",
            KeyType::StrOrNull => "must be a string or null",
            KeyType::List => "must be a list",
            KeyType::ListOrNull => "must be a list or null",
            KeyType::Dict => "must be a dict",
            KeyType::DictOrAll => "must be a dict or \"*\"",
        }
    }
}

/// One accepted recipe key. `required` documents the keys the kind's replay cannot run
/// without; the kind's own parser refuses their absence (with its own message).
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeySpec {
    pub key: &'static str,
    pub ty: KeyType,
    pub required: bool,
}

const fn req(key: &'static str, ty: KeyType) -> KeySpec {
    KeySpec {
        key,
        ty,
        required: true,
    }
}

const fn opt(key: &'static str, ty: KeyType) -> KeySpec {
    KeySpec {
        key,
        ty,
        required: false,
    }
}

use KeyType::{
    BoolOrNull, Dict, DictOrAll, Draft, Flag, Integer, List, ListOrNull, Number, NumberOrNull, Str,
    StrOrNull,
};

/// Every key each native kind accepts, besides `kind` and the universal optional `xform`
/// (a 16-number list or null). MEASURED (2026-12-08) against every producer on main
/// (`bridge.py`, `sweep.py`, `surfacing_backend.py`, `cap_worker.py`, `occt_backend.py`),
/// the 107 retired-Python goldens and the family case files: every key any of them writes
/// is listed. Anything else is REFUSED BY NAME -- a key replay does not understand would
/// otherwise be silently ignored and a different solid rebuilt after save/reload.
pub(crate) const RECIPE_SCHEMAS: &[(&str, &[KeySpec])] = &[
    (
        "boolean",
        &[
            req("op", Str),
            req("a", Dict),
            req("b", Dict),
            opt("merge_coplanar", BoolOrNull),
        ],
    ),
    (
        "box",
        &[req("dx", Number), req("dy", Number), req("dz", Number)],
    ),
    ("brep_data", &[req("data", Dict), opt("tolerance", Number)]),
    (
        "cap",
        &[
            req("a", Dict),
            // Versioned (exact snapshot-bound) caps; historical caps carry only `a`.
            opt("version", Integer),
            opt("tolerance", Number),
            opt("source", Dict),
            opt("result", Dict),
        ],
    ),
    ("chamfer", BEVEL_KEYS),
    ("cone", &[req("radius", Number), req("height", Number)]),
    ("cylinder", &[req("radius", Number), req("height", Number)]),
    ("degree", &[req("a", Dict), req("degree", Integer)]),
    ("edge_surface", &[req("curves", List)]),
    (
        "extrude_to_boundary",
        &[
            req("source", Dict),
            req("boundary", Dict),
            req("dir", List),
            opt("source_kind", StrOrNull),
            opt("both", Flag),
            opt("solid", Flag),
            opt("draft", Draft),
            opt("split_at_tangents", Flag),
            opt("sweep", Dict),
            opt("covered", Flag),
        ],
    ),
    (
        "extrude_to_point",
        &[req("profile", Dict), req("apex", List), opt("solid", Flag)],
    ),
    (
        "extrusion",
        &[
            req("profile", Dict),
            req("dir", List),
            opt("both", Flag),
            opt("solid", Flag),
            opt("draft", Draft),
            opt("corners", Str),
            opt("flip", Flag),
        ],
    ),
    ("face", &[req("a", Dict), req("index", Number)]),
    ("fillet", BEVEL_KEYS),
    ("infinite_plane", &[req("a", Dict)]),
    (
        "join_exact",
        &[
            req("version", Integer),
            req("operands", List),
            req("tolerance", Number),
            req("result", Dict),
        ],
    ),
    (
        "local_move",
        &[
            req("a", Dict),
            req("component", Str),
            req("index", Number),
            req("vector", List),
            req("target", Dict),
        ],
    ),
    (
        "loft",
        &[
            req("curves", List),
            opt("style", StrOrNull),
            opt("closed", Flag),
            opt("cap", Flag),
            opt("start_point", ListOrNull),
            opt("end_point", ListOrNull),
        ],
    ),
    (
        "native_master",
        &[
            req("data", Str),
            opt("encoding", Str),
            opt("wrapper_type", StrOrNull),
        ],
    ),
    (
        "offset",
        &[req("a", Dict), req("distance", Number), opt("solid", Flag)],
    ),
    (
        "pipe",
        &[
            req("rail", Dict),
            req("radius", Number),
            opt("end_radius", NumberOrNull),
            opt("blend", StrOrNull),
            // PR #290: Cap=Round and the two-wall Thick pipe (native adapters).
            opt("cap", StrOrNull),
            opt("inner_radius", NumberOrNull),
            opt("inner_end_radius", NumberOrNull),
            // Issue #510: intermediate (normalized_arc_length, radius) stations along the rail.
            opt("stations", ListOrNull),
        ],
    ),
    (
        "planar_face",
        &[req("loops", List), opt("shrink", BoolOrNull)],
    ),
    (
        "plane_section",
        &[req("a", Dict), req("origin", List), req("normal", List)],
    ),
    (
        "polyhedron",
        &[req("vertices", List), req("faces", List), opt("open", Flag)],
    ),
    (
        "prism",
        &[
            req("a", Dict),
            req("dir", List),
            opt("both", Flag),
            opt("solid", Flag),
            opt("split_at_tangents", Flag),
            // ExtrudeSrfTapered (#1219): the draft angle in degrees (same sign
            // convention as "extrusion": positive drafts inward), the corner
            // style and the angle-direction flip.
            opt("draft", Draft),
            opt("corners", Str),
            opt("flip", Flag),
        ],
    ),
    ("reverse", &[req("a", Dict)]),
    (
        "revolve",
        &[
            req("profile", Dict),
            req("origin", List),
            req("axis", List),
            req("angle", Number),
        ],
    ),
    (
        "shell",
        &[
            req("a", Dict),
            req("remove", List),
            req("thickness", Number),
        ],
    ),
    ("sphere", &[req("radius", Number)]),
    (
        "split_isocurve_piece",
        &[
            req("a", Dict),
            req("u_params", List),
            req("v_params", List),
            req("signature", DictOrAll),
            opt("shrink", BoolOrNull),
        ],
    ),
    (
        "split_piece",
        &[
            req("a", Dict),
            req("curves", List),
            req("signature", DictOrAll),
            opt("shrink", BoolOrNull),
        ],
    ),
    (
        "subd_to_nurbs",
        &[
            req("version", Integer),
            req("cage", Str),
            req("packed", Flag),
            req("ev_process", Str),
            req("tolerance", Number),
            req("max_levels", Integer),
        ],
    ),
    (
        "sweep1",
        &[
            req("rail", Dict),
            req("section", Dict),
            opt("binormal", ListOrNull),
            opt("start_point", ListOrNull),
            opt("end_point", ListOrNull),
        ],
    ),
    (
        "sweep1_closed_approx",
        &[
            req("version", Integer),
            req("rail", Dict),
            req("sections", List),
            req("parameters", List),
            req("tolerance", Number),
        ],
    ),
    (
        "sweep1_freeform_approx",
        &[
            req("version", Integer),
            req("rail", Dict),
            req("sections", List),
            req("parameters", List),
            req("reverse", ListOrNull),
            req("tolerance", Number),
            // Construction provenance (source ids/hashes); recorded, never geometry.
            opt("source_provenance", Dict),
        ],
    ),
    (
        "sweep1_parallel",
        &[
            req("version", Integer),
            req("rail", Dict),
            req("sections", List),
            req("parameters", List),
            req("axis", List),
            req("across", List),
            req("reverse", ListOrNull),
            req("tolerance", Number),
        ],
    ),
    ("thick_surface", &[req("a", Dict), req("distance", Number)]),
    ("torus", &[req("major", Number), req("minor", Number)]),
    (
        "truncated_cone",
        &[
            req("radius", Number),
            req("top", Number),
            req("height", Number),
        ],
    ),
    (
        "tube",
        &[
            req("outer", Number),
            req("inner", Number),
            req("height", Number),
        ],
    ),
];

const BEVEL_KEYS: &[KeySpec] = &[
    req("a", Dict),
    req("size", Number),
    opt("edges", ListOrNull),
    opt("edge_targets", ListOrNull),
    opt("edge_radii", ListOrNull),
    opt("edge_endpoints", ListOrNull),
    opt("trim_and_join", Flag),
];

pub(crate) fn schema(kind: &str) -> Option<&'static [KeySpec]> {
    RECIPE_SCHEMAS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, keys)| *keys)
}

/// Refuse, by kind and key name, any key `kind` does not accept or any accepted key of the
/// wrong JSON type. Kinds without a schema are refused elsewhere (not native yet).
pub(crate) fn check_recipe_keys(kind: &str, recipe: &Map<String, Value>) -> Result<(), Refusal> {
    let Some(keys) = schema(kind) else {
        return Ok(());
    };
    for (key, value) in recipe {
        let ty = match key.as_str() {
            "kind" => continue,
            "xform" => ListOrNull,
            _ => match keys.iter().find(|s| s.key == key) {
                Some(spec) => spec.ty,
                None => {
                    let listed = |required: bool, base: &'static str| {
                        std::iter::once(base)
                            .filter(|b| !b.is_empty())
                            .chain(
                                keys.iter()
                                    .filter(|s| s.required == required)
                                    .map(|s| s.key),
                            )
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    return Err(refuse(format!(
                        "recipe kind {kind:?} has unsupported key '{key}'; the {kind:?} recipe accepts only required ({}) and optional ({}). Refused rather than ignored, which would rebuild a different solid",
                        listed(true, "kind"),
                        listed(false, "xform")
                    )));
                }
            },
        };
        if !ty.accepts(value) {
            return Err(refuse(format!(
                "the {kind:?} recipe's '{key}' {} (got {})",
                ty.expectation(),
                shown(value)
            )));
        }
    }
    Ok(())
}

/// A JSON value for a refusal message, cut short so a misplaced payload cannot flood it.
fn shown(value: &Value) -> String {
    let text = value.to_string();
    match text.char_indices().nth(60) {
        Some((cut, _)) => format!("{}...", &text[..cut]),
        None => text,
    }
}

/// A native replay context. `.1`: the caller runs inside a memory/time supervisor
/// (`REPLAY_FLAG_SUPERVISED`), which untrusted Cap decode/closure requires.
pub(crate) struct Replay(
    *mut c_void,
    pub(crate) bool,
    pub(crate) std::cell::Cell<u32>,
);

impl Drop for Replay {
    fn drop(&mut self) {
        unsafe { narwhal_occt_adapter_replay_free(self.0) };
    }
}

impl Replay {
    pub(crate) fn new(supervised: bool) -> Result<Self, Refusal> {
        let pointer = unsafe { narwhal_occt_adapter_replay_new() };
        if pointer.is_null() {
            return Err(Refusal {
                code: ERROR_UNEXPECTED_FAILURE,
                detail: "native replay context allocation failed".into(),
            });
        }
        Ok(Self(pointer, supervised, std::cell::Cell::new(0)))
    }

    pub(crate) fn context(&self) -> *mut c_void {
        self.0
    }

    pub(crate) fn check(&self, status: i32, kind: &str) -> Result<(), Refusal> {
        if status == ADAPTER_OK {
            return Ok(());
        }
        let code = adapter_error(status);
        let what = if code == ERROR_KERNEL_FAILURE {
            "the OCCT operation failed"
        } else {
            "the native operation was refused"
        };
        Err(Refusal {
            code,
            detail: format!("native replay of the {kind:?} recipe failed: {what}"),
        })
    }

    fn primitive(&self, kind: &str, code: u32, params: &[f64]) -> Result<(), Refusal> {
        let status = unsafe {
            narwhal_occt_adapter_replay_primitive(self.0, code, params.as_ptr(), params.len())
        };
        self.check(status, kind)
    }
}

/// Python `float(x)` on a JSON number. Recipes written by the app hold numbers only.
fn number(recipe: &Map<String, Value>, kind: &str, key: &str) -> Result<f64, Refusal> {
    match recipe.get(key) {
        None => Err(refuse(format!(
            "the {kind:?} recipe is missing '{key}'; it needs {}",
            required_keys(kind)
        ))),
        Some(value) => value.as_f64().filter(|v| v.is_finite()).ok_or_else(|| {
            refuse(format!(
                "the {kind:?} recipe's '{key}' is not a finite number"
            ))
        }),
    }
}

fn required_keys(kind: &str) -> &'static str {
    match kind {
        "box" => "('dx', 'dy', 'dz')",
        "cylinder" | "cone" => "('radius', 'height')",
        "sphere" => "('radius',)",
        "torus" => "('major', 'minor')",
        "truncated_cone" => "('radius', 'top', 'height')",
        "tube" => "('outer', 'inner', 'height')",
        "boolean" => "('op', 'a', 'b')",
        "degree" => "('a', 'degree')",
        "extrude_to_boundary" => "('source', 'boundary', 'dir')",
        "extrude_to_point" => "('profile', 'apex')",
        "native_master" => "('data',)",
        "reverse" => "('a',)",
        "split_isocurve_piece" => "('a', 'u_params', 'v_params', 'signature')",
        _ => "its parameters",
    }
}

fn child<'a>(recipe: &'a Map<String, Value>, kind: &str, key: &str) -> Result<&'a Value, Refusal> {
    recipe.get(key).ok_or_else(|| {
        refuse(format!(
            "the {kind:?} recipe is missing '{key}'; it needs {}",
            required_keys(kind)
        ))
    })
}

/// `occt_backend.native_master_bytes`.
pub(crate) fn native_master_bytes(recipe: &Map<String, Value>) -> Result<Vec<u8>, Refusal> {
    match recipe.get("encoding") {
        None => {}
        Some(Value::String(s)) if s == "OCCT BinTools" => {}
        Some(other) => {
            return Err(refuse(format!(
                "unsupported native_master encoding {other}"
            )))
        }
    }
    let text = match recipe.get("data") {
        Some(Value::String(text)) => text,
        Some(_) => return Err(refuse("native_master data is not valid base64")),
        None => {
            return Err(refuse(
                "the \"native_master\" recipe is missing 'data'; it needs ('data',)",
            ))
        }
    };
    let data = base64::engine::general_purpose::STANDARD
        .decode(text.as_bytes())
        .map_err(|e| refuse(format!("native_master data is not valid base64: {e}")))?;
    if data.is_empty() {
        return Err(refuse("native_master data is empty"));
    }
    Ok(data)
}

/// Row-major 16-float affine matrix (flat, or 4 rows of 4), `occt_backend.transform`.
pub fn parse_matrix(value: &Value) -> Result<[f64; 16], Refusal> {
    let items = value
        .as_array()
        .ok_or_else(|| refuse("a transform must be a list of 16 numbers"))?;
    let mut flat = Vec::with_capacity(16);
    if items.len() == 4 && items.iter().all(Value::is_array) {
        for row in items {
            for v in row.as_array().into_iter().flatten() {
                flat.push(v.clone());
            }
        }
    } else {
        flat.extend(items.iter().cloned());
    }
    if flat.len() != 16 {
        return Err(refuse(format!(
            "a transform needs 16 numbers (got {})",
            flat.len()
        )));
    }
    let mut m = [0.0; 16];
    for (slot, v) in m.iter_mut().zip(&flat) {
        *slot = v
            .as_f64()
            .filter(|x| x.is_finite())
            .ok_or_else(|| refuse("a transform entry is not a finite number"))?;
    }
    let last = &m[12..];
    if last[0].abs() > 1e-12
        || last[1].abs() > 1e-12
        || last[2].abs() > 1e-12
        || (last[3] - 1.0).abs() > 1e-12
    {
        return Err(refuse(format!(
            "only affine transforms can be applied to a solid; this matrix's last row is ({}, {}, {}, {}), not (0, 0, 0, 1)",
            last[0], last[1], last[2], last[3]
        )));
    }
    Ok(m)
}

/// `occt_backend.is_similarity`: rotation/reflection times one uniform scale.
pub fn is_similarity(m: &[f64; 16], tol: f64) -> bool {
    let cols = [[m[0], m[4], m[8]], [m[1], m[5], m[9]], [m[2], m[6], m[10]]];
    let mut g = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            g[i][j] = (0..3).map(|k| cols[i][k] * cols[j][k]).sum();
        }
    }
    let s2 = (g[0][0] + g[1][1] + g[2][2]) / 3.0;
    if s2 <= 0.0 {
        return false;
    }
    (0..3).all(|i| (0..3).all(|j| (g[i][j] - if i == j { s2 } else { 0.0 }).abs() <= tol * s2))
}

fn determinant(m: &[f64; 16]) -> f64 {
    m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
        + m[2] * (m[4] * m[9] - m[5] * m[8])
}

fn apply_transform(replay: &Replay, kind: &str, value: &Value) -> Result<(), Refusal> {
    let m = parse_matrix(value)?;
    let similarity = is_similarity(&m, 1e-12);
    if !similarity && determinant(&m).abs() < 1e-15 {
        return Err(refuse(
            "the transform flattens the solid (its matrix is singular) -- a zero scale cannot be applied to a solid",
        ));
    }
    let status = unsafe {
        narwhal_occt_adapter_replay_transform(
            replay.0,
            m.as_ptr(),
            u32::from(similarity),
            1,
            ANALYTIC_RECOGNITION_TOL,
        )
    };
    replay.check(status, kind)
}

/// `occt_backend.transform`: a similarity (rotation/reflection times one uniform scale)
/// through `BRepBuilderAPI_Transform`, every surface kept as it is. A NON-similarity affine
/// map (non-uniform scale, shear) through
/// `BRepBuilderAPI_GTransform` on a mesh-free copy (every face becomes an exact B-spline),
/// then, when `recognise`, each face that IS still a plane / cylinder / cone / sphere /
/// torus rebuilt as that surface (`ANALYTIC_RECOGNITION_TOL`). A singular matrix is refused.
pub fn general_transform(shape: &[u8], m: &[f64; 16], recognise: bool) -> Result<Vec<u8>, Refusal> {
    if m.iter().any(|v| !v.is_finite()) {
        return Err(refuse("a transform matrix must be finite"));
    }
    // A similarity (rotation/reflection times one uniform scale) goes through
    // BRepBuilderAPI_Transform and keeps every surface; anything else through GTransform.
    let similarity = is_similarity(m, 1e-12);
    if !similarity && determinant(m).abs() < 1e-15 {
        return Err(refuse(
            "the transform flattens the solid (its matrix is singular) -- a zero scale cannot be applied to a solid",
        ));
    }
    let replay = Replay::new(false)?;
    let status =
        unsafe { narwhal_occt_adapter_replay_bytes(replay.0, shape.as_ptr(), shape.len()) };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the shape to transform could not be read".into(),
        });
    }
    let status = unsafe {
        narwhal_occt_adapter_replay_transform(
            replay.0,
            m.as_ptr(),
            u32::from(similarity),
            u32::from(recognise),
            ANALYTIC_RECOGNITION_TOL,
        )
    };
    if status != ADAPTER_OK {
        return Err(Refusal {
            code: adapter_error(status),
            detail: if similarity {
                "the transform did not complete".into()
            } else {
                "could not apply the non-uniform transform".into()
            },
        });
    }
    serialize_top(&replay)
}

type CachedTransform = (Vec<u8>, Result<Vec<u8>, Refusal>);
static LAST_TRANSFORM: Mutex<Option<CachedTransform>> = Mutex::new(None);

/// Exact BinTools bytes of `input` (BinTools) under the row-major affine 4x4 `matrix`
/// through `BRepBuilderAPI_GTransform` (`recognise` 1: faces that are still analytic are
/// rebuilt as such). Returns the byte count, copying only when `capacity` holds it (a short
/// capacity keeps the result for an immediate identical call); negative error + NUL detail.
/// # Safety
/// `input` readable for `input_length` bytes, `matrix` for 16 f64s, `output` writable for
/// `capacity` bytes, `detail` for `detail_capacity` bytes.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_general_transform_v1(
    input: *const u8,
    input_length: usize,
    matrix: *const f64,
    recognise: u32,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        write_detail(detail, detail_capacity, "");
        if input_length == 0
            || recognise > 1
            || !span_metadata_is_valid(input, input_length)
            || !span_metadata_is_valid(matrix, 16)
            || !output_metadata_is_valid(output, capacity)
        {
            return crate::ERROR_INVALID_ARGUMENT;
        }
        if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let shape = unsafe { std::slice::from_raw_parts(input, input_length) };
        let mut m = [0f64; 16];
        m.copy_from_slice(unsafe { std::slice::from_raw_parts(matrix, 16) });
        let mut key = shape.to_vec();
        for v in m {
            key.extend_from_slice(&v.to_le_bytes());
        }
        key.push(recognise as u8);
        let mut last = match LAST_TRANSFORM.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !matches!(&*last, Some((cached, _)) if *cached == key) {
            *last = Some((key, general_transform(shape, &m, recognise == 1)));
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
            Ok(bytes) => {
                let n = bytes.len() as i64;
                if capacity >= bytes.len() {
                    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                    *last = None;
                }
                n
            }
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

pub(crate) fn eval(replay: &Replay, value: &Value, depth: usize) -> Result<(), Refusal> {
    if depth > MAX_RECIPE_DEPTH {
        return Err(refuse(format!(
            "recipe nested deeper than {MAX_RECIPE_DEPTH}; refusing to rebuild rather than hang on a cyclic or runaway construction tree"
        )));
    }
    let recipe = value.as_object().ok_or_else(|| {
        refuse(format!(
            "a recipe must be a dict (got {})",
            match value {
                Value::Null => "NoneType",
                Value::Bool(_) => "bool",
                Value::Number(_) => "number",
                Value::String(_) => "str",
                Value::Array(_) => "list",
                Value::Object(_) => "dict",
            }
        ))
    })?;
    let kind = match recipe.get("kind") {
        Some(Value::String(kind)) => kind.as_str(),
        other => {
            return Err(refuse(format!(
                "no native recipe for {}; natively rebuildable kinds are {}",
                other.map_or("None".to_string(), Value::to_string),
                NATIVE_KINDS.join(", ")
            )))
        }
    };
    check_recipe_keys(kind, recipe)?;
    let n = |key: &str| number(recipe, kind, key);
    match kind {
        "box" => replay.primitive(kind, 1, &[n("dx")?, n("dy")?, n("dz")?])?,
        "cylinder" => replay.primitive(kind, 2, &[n("radius")?, n("height")?])?,
        "sphere" => replay.primitive(kind, 3, &[n("radius")?])?,
        "cone" => replay.primitive(kind, 4, &[n("radius")?, 0.0, n("height")?])?,
        "torus" => {
            let (major, minor) = (n("major")?, n("minor")?);
            if !(0.0 < minor && minor < major) {
                return Err(refuse(format!(
                    "a torus needs 0 < minor radius < major radius (got major {major}, minor {minor}); a spindle or horn torus intersects itself"
                )));
            }
            replay.primitive(kind, 5, &[major, minor])?
        }
        "truncated_cone" => {
            let (r1, r2, h) = (n("radius")?, n("top")?, n("height")?);
            if r1 <= 0.0 || r2 <= 0.0 || h <= 0.0 || (r1 - r2).abs() <= 1e-12 {
                return Err(refuse(format!(
                    "a truncated cone needs two DIFFERENT positive radii and a positive height (got {r1}, {r2}, {h})"
                )));
            }
            replay.primitive(kind, 4, &[r1, r2, h])?
        }
        "tube" => {
            let (ro, ri, h) = (n("outer")?, n("inner")?, n("height")?);
            if !(0.0 < ri && ri < ro) || h <= 0.0 {
                return Err(refuse(format!(
                    "a tube needs 0 < inner radius < outer radius and a positive height (got outer {ro}, inner {ri}, height {h})"
                )));
            }
            // occt_backend.make_tube: outer MINUS an inner cutter overshooting both caps.
            replay.primitive(kind, 2, &[ro, h])?;
            replay.primitive(kind, 6, &[0.0, 0.0, -h, 0.0, 0.0, 1.0, ri, 3.0 * h])?;
            let status = unsafe { narwhal_occt_adapter_replay_boolean(replay.0, 2, 1) };
            replay.check(status, kind)?
        }
        "native_master" => {
            let data = native_master_bytes(recipe)?;
            let wrapper = match recipe.get("wrapper_type") {
                None | Some(Value::Null) => "",
                Some(Value::String(w)) => w.as_str(),
                Some(other) => {
                    return Err(refuse(format!(
                        "cannot read a binary BRep back as a {other}"
                    )))
                }
            };
            let status =
                unsafe { narwhal_occt_adapter_replay_bytes(replay.0, data.as_ptr(), data.len()) };
            replay.check(status, kind)?;
            crate::recipe_composite::check_wrapper_type(replay, wrapper)?
        }
        "boolean" => {
            let op = match child(recipe, kind, "op")? {
                Value::String(op) if op == "UNION" => 1,
                Value::String(op) if op == "DIFFERENCE" => 2,
                Value::String(op) if op == "INTERSECTION" => 3,
                // Legacy alias: files saved before the record-time fix stored the
                // modifier enum "INTERSECT"; read it so historical saves rebuild exactly.
                Value::String(op) if op == "INTERSECT" => 3,
                other => {
                    return Err(refuse(format!(
                        "unknown boolean {other}; expected one of ('UNION', 'DIFFERENCE', 'INTERSECTION')"
                    )))
                }
            };
            // Optional, default true: merge same-domain faces after the boolean. The live
            // plural boolean keeps the builder's exact topology (`merge_coplanar: false`).
            let merge = match recipe.get("merge_coplanar") {
                None | Some(Value::Null) | Some(Value::Bool(true)) => 1,
                Some(Value::Bool(false)) => 0,
                Some(other) => {
                    return Err(refuse(format!(
                        "the \"boolean\" recipe's 'merge_coplanar' must be true or false (got {other})"
                    )))
                }
            };
            eval(replay, child(recipe, kind, "a")?, depth + 1)?;
            eval(replay, child(recipe, kind, "b")?, depth + 1)?;
            let status = unsafe { narwhal_occt_adapter_replay_boolean(replay.0, op, merge) };
            if adapter_error(status) == ERROR_KERNEL_FAILURE {
                return Err(Refusal {
                    code: ERROR_KERNEL_FAILURE,
                    detail: format!(
                        "native replay of the {kind:?} recipe failed: the exact boolean failed or produced no solid -- the inputs may not overlap"
                    ),
                });
            }
            replay.check(status, kind)?
        }
        "reverse" => {
            eval(replay, child(recipe, kind, "a")?, depth + 1)?;
            let mut reason: u32 = 0;
            let status = unsafe { narwhal_occt_adapter_replay_reverse(replay.0, &mut reason) };
            if adapter_error(status) == crate::ERROR_POLICY_REFUSED {
                let message = match reason {
                    REVERSE_REFUSAL_NULL_SHAPE => "has no exact shape to reverse",
                    REVERSE_REFUSAL_CLOSED_SOLID => {
                        "is a closed solid -- closed solids cannot be flipped inward"
                    }
                    REVERSE_REFUSAL_CLOSED_SHELL => {
                        "is a closed shell -- closed solids cannot be flipped inward"
                    }
                    REVERSE_REFUSAL_EMPTY_COMPOUND => {
                        "has an empty analytic master; Flip/Reverse does not apply"
                    }
                    REVERSE_REFUSAL_UNSUPPORTED_TOPOLOGY => {
                        "has an unsupported topology; Flip/Reverse does not apply"
                    }
                    _ => "cannot be reversed",
                };
                return Err(Refusal {
                    code: crate::ERROR_POLICY_REFUSED,
                    detail: format!("the {kind:?} recipe: {message}"),
                });
            }
            replay.check(status, kind)?
        }
        "degree" => {
            let target = match recipe.get("degree") {
                None => {
                    return Err(refuse(format!(
                        "the {kind:?} recipe is missing 'degree'; it needs {}",
                        required_keys(kind)
                    )))
                }
                Some(value) => value
                    .as_i64()
                    .ok_or_else(|| refuse("the \"degree\" recipe's 'degree' must be an integer"))?,
            };
            if !(1..=25).contains(&target) {
                return Err(refuse(format!(
                    "the \"degree\" recipe's 'degree' must be an integer between 1 and 25 (got {target})"
                )));
            }
            eval(replay, child(recipe, kind, "a")?, depth + 1)?;
            let status =
                unsafe { narwhal_occt_adapter_replay_increase_degree(replay.0, target as u32) };
            if adapter_error(status) == crate::ERROR_POLICY_REFUSED {
                return Err(Refusal {
                    code: ERROR_RECIPE_REFUSED,
                    detail: format!(
                        "native replay of the {kind:?} recipe refused: only exact degree raising on curves is supported (lowering and non-curve shapes are refused)"
                    ),
                });
            }
            replay.check(status, kind)?
        }
        other if crate::recipe_composite::eval_composite_kind(
            replay,
            other,
            recipe,
            &mut |operand| eval(replay, operand, depth + 1),
        )? => {}
        other if crate::recipe_profiles::eval_profile_kind(
            replay,
            other,
            recipe,
            &mut |operand| eval(replay, operand, depth + 1),
        )? => {}
        other if crate::recipe_surfaces::eval_surface_kind(
            replay,
            other,
            recipe,
            &mut |operand| eval(replay, operand, depth + 1),
        )? => {}
        other if crate::subd_nurbs::eval_subd_kind(replay, other, recipe)? => {}
        other if crate::recipe_bevels::eval_bevel_kind(
            replay,
            other,
            recipe,
            &mut |operand| eval(replay, operand, depth + 1),
        )? => {}
        other => {
            return Err(refuse(format!(
                "no native recipe for {other:?} yet; natively rebuildable kinds are {}. Refused rather than approximated",
                NATIVE_KINDS.join(", ")
            )))
        }
    }
    match recipe.get("xform") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) if a.is_empty() => {}
        Some(xform) => apply_transform(replay, kind, xform)?,
    }
    if kind == "cap" && replay.2.get() == 0 {
        // A cap with no cap ancestor is where the Python parent hands the whole subtree
        // (outer xform included) to the supervised worker and reads the result back.
        crate::recipe_composite::worker_boundary(replay)?;
    }
    Ok(())
}

/// Replay one recipe tree to exact BinTools bytes (no triangulation).
pub fn replay_recipe(json: &[u8], flags: u32) -> Result<Vec<u8>, Refusal> {
    replay(json, flags, false)
}

/// The same replay for one thread of a batch. A step that would reach an OCCT operation
/// with process-wide state stops with `recipe_batch::ERROR_DEFERRED` instead of running it.
pub(crate) fn replay_recipe_beside_others(json: &[u8]) -> Result<Vec<u8>, Refusal> {
    replay(json, 0, true)
}

fn replay(json: &[u8], flags: u32, beside_others: bool) -> Result<Vec<u8>, Refusal> {
    if flags & !(REPLAY_FLAG_SUPERVISED | REPLAY_FLAG_IN_WORKER) != 0 {
        return Err(refuse(format!("unknown native replay flags {flags:#x}")));
    }
    let value: Value = serde_json::from_slice(json)
        .map_err(|e| refuse(format!("the recipe is not valid JSON: {e}")))?;
    let replay = Replay::new(flags & REPLAY_FLAG_SUPERVISED != 0)?;
    if flags & REPLAY_FLAG_IN_WORKER != 0 {
        if flags & REPLAY_FLAG_SUPERVISED == 0 {
            return Err(refuse(
                "REPLAY_FLAG_IN_WORKER requires REPLAY_FLAG_SUPERVISED",
            ));
        }
        // Already inside the worker: no cap crosses a transport boundary.
        replay.2.set(1);
    }
    if beside_others {
        unsafe { narwhal_occt_adapter_replay_set_beside_others(replay.0) };
    }
    let built = eval(&replay, &value, 0);
    if unsafe { narwhal_occt_adapter_replay_deferred(replay.0) } != 0 {
        return Err(Refusal {
            code: crate::recipe_batch::ERROR_DEFERRED,
            detail:
                "merging these faces may approximate a closed surface, which must run on its own"
                    .into(),
        });
    }
    built?;
    serialize_top(&replay)
}

/// The replay stack's result as exact BinTools bytes (no triangulation).
pub(crate) fn serialize_top(replay: &Replay) -> Result<Vec<u8>, Refusal> {
    let mut required = 0usize;
    let status =
        unsafe { narwhal_occt_adapter_replay_finish(replay.0, ptr::null_mut(), 0, &mut required) };
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return Err(Refusal {
            code: adapter_error(status),
            detail: "the replayed shape could not be serialized".into(),
        });
    }
    if required > MAX_BUFFER_BYTES {
        return Err(Refusal {
            code: ERROR_LIMIT_EXCEEDED,
            detail: "the replayed shape exceeds the 512 MiB transport limit".into(),
        });
    }
    let mut out = vec![0u8; required];
    let status = unsafe {
        narwhal_occt_adapter_replay_finish(replay.0, out.as_mut_ptr(), out.len(), &mut required)
    };
    if status != ADAPTER_OK || required != out.len() {
        return Err(Refusal {
            code: ERROR_UNEXPECTED_FAILURE,
            detail: "the replayed shape changed size while serializing".into(),
        });
    }
    Ok(out)
}

/// One-entry cache so the caller-owned two-pass convention does not replay twice.
/// (exact input JSON, its replay outcome)
type CachedReplay = (Vec<u8>, Result<Vec<u8>, Refusal>);
static LAST: Mutex<Option<CachedReplay>> = Mutex::new(None);

/// Hold off every single replay while a batch runs.
pub(crate) fn exclusive() -> impl Drop {
    LAST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The caller is a memory/time-supervised worker (Cap closure may run).
pub const REPLAY_FLAG_SUPERVISED: u32 = 1;
/// The caller IS the supervised Cap worker (no worker transport to reproduce).
pub const REPLAY_FLAG_IN_WORKER: u32 = 2;

pub(crate) fn write_detail(detail: *mut u8, capacity: usize, text: &str) {
    if capacity == 0 || !output_metadata_is_valid(detail, capacity) {
        return;
    }
    let bytes = text.as_bytes();
    let mut n = bytes.len().min(capacity - 1);
    while n > 0 && !text.is_char_boundary(n) {
        n -= 1;
    }
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), detail, n);
        ptr::write(detail.add(n), 0);
    }
}

fn replay_impl(
    input: *const u8,
    input_length: usize,
    flags: u32,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    write_detail(detail, detail_capacity, "");
    if input_length == 0 || !span_metadata_is_valid(input, input_length) {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    if input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !output_metadata_is_valid(output, capacity) {
        return crate::ERROR_INVALID_ARGUMENT;
    }
    let json = unsafe { std::slice::from_raw_parts(input, input_length) };
    let mut last = match LAST.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut key = json.to_vec();
    key.extend_from_slice(&flags.to_le_bytes());
    let cached = matches!(&*last, Some((cached, _)) if *cached == key);
    if !cached {
        *last = Some((key, replay_recipe(json, flags)));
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
        Ok(bytes) => {
            if capacity >= bytes.len() {
                unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
                let n = bytes.len() as i64;
                *last = None;
                n
            } else {
                bytes.len() as i64
            }
        }
    }
}

/// Replay a persisted recipe tree (UTF-8 JSON) to exact OCCT BinTools bytes.
///
/// Two-pass caller-owned output: with a too-small `capacity` the required size is
/// returned and the result is kept for an immediate second call with the same input.
/// `detail` (optional, `detail_capacity` bytes) receives a NUL-terminated message
/// naming the kind on any failure. Returns -10 for a malformed or not-yet-native recipe.
/// `flags`: `REPLAY_FLAG_SUPERVISED` (1) when the caller runs under a memory/time supervisor;
/// without it, recipes needing exact Cap closure are refused.
///
/// # Safety
///
/// `input` must be readable for `input_length` bytes; `output`/`detail` writable for their
/// capacities when nonzero.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_recipe_replay_v1(
    input: *const u8,
    input_length: usize,
    flags: u32,
    output: *mut u8,
    capacity: usize,
    detail: *mut u8,
    detail_capacity: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        replay_impl(
            input,
            input_length,
            flags,
            output,
            capacity,
            detail,
            detail_capacity,
        )
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_detmath::DetMath;

    fn refusal(json: &str) -> Refusal {
        replay_recipe(json.as_bytes(), 0).expect_err("must refuse")
    }

    #[test]
    fn unknown_kind_is_refused_by_name() {
        let r = refusal(r#"{"kind":"network_surface"}"#);
        assert_eq!(r.code, ERROR_RECIPE_REFUSED);
        assert!(r.detail.contains("\"network_surface\""), "{}", r.detail);
        assert!(r.detail.contains("truncated_cone"), "{}", r.detail);
    }

    #[test]
    fn malformed_inputs_are_refused() {
        for (json, needle) in [
            ("[1]", "must be a dict"),
            (r#"{"kind":"box","dx":1,"dy":2}"#, "missing 'dz'"),
            (
                r#"{"kind":"box","dx":"1","dy":2,"dz":3}"#,
                "'dx' is not a finite number",
            ),
            (r#"{"kind":"torus","major":1,"minor":2}"#, "spindle or horn"),
            (
                r#"{"kind":"tube","outer":1,"inner":1,"height":2}"#,
                "inner radius < outer",
            ),
            (
                r#"{"kind":"truncated_cone","radius":2,"top":2,"height":1}"#,
                "DIFFERENT",
            ),
            (
                r#"{"kind":"boolean","op":"XOR","a":{},"b":{}}"#,
                "unknown boolean",
            ),
            (
                r#"{"kind":"native_master","data":"!!"}"#,
                "not valid base64",
            ),
            (r#"{"kind":"native_master","data":""}"#, "empty"),
            (
                r#"{"kind":"box","dx":1,"dy":1,"dz":1,"xform":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,1,1]}"#,
                "only affine",
            ),
            (
                r#"{"kind":"box","dx":1,"dy":1,"dz":1,"xform":[1,0,0]}"#,
                "16 numbers",
            ),
            (
                r#"{"kind":"box","dx":1,"dy":1,"dz":1,"xform":[0,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]}"#,
                "singular",
            ),
            ("not json", "not valid JSON"),
        ] {
            let r = refusal(json);
            assert_eq!(r.code, ERROR_RECIPE_REFUSED, "{json}");
            assert!(r.detail.contains(needle), "{json}: {}", r.detail);
        }
    }

    const BOX: &str = r#"{"kind":"box","dx":4,"dy":4,"dz":4}"#;

    fn union(merge: &str) -> Vec<u8> {
        // Two overlapping cylinders sharing top and bottom planes: the builder leaves
        // 9 faces with seams on both lids; unification merges them to 4.
        let a = r#"{"kind":"cylinder","radius":3,"height":5}"#;
        let b = r#"{"kind":"cylinder","radius":3,"height":5,"xform":[1,0,0,2, 0,1,0,0, 0,0,1,0, 0,0,0,1]}"#;
        let json = format!(r#"{{"kind":"boolean","op":"UNION","a":{a},"b":{b}{merge}}}"#);
        replay_recipe(json.as_bytes(), 0).expect("cylinder UNION cylinder replays")
    }

    unsafe extern "C" {
        fn narwhal_occt_adapter_boolean_cleanup_probe(
            data: *const u8,
            length: usize,
            radius: f64,
            out: *mut f64,
        ) -> i32;
    }

    /// [INTERNAL edge uses, one-use edges with two p-curves, top fillet valid (1/0/-1)].
    fn cleanup_probe(brep: &[u8], radius: f64) -> [f64; 3] {
        let mut out = [f64::NAN; 3];
        let status = unsafe {
            narwhal_occt_adapter_boolean_cleanup_probe(
                brep.as_ptr(),
                brep.len(),
                radius,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        out
    }

    #[test]
    fn boolean_cleanup_gives_a_one_sided_seam_one_curve() {
        // mitcad#4417: a cylinder cut flat along its seam line (x = r, y = 0) down to a step.
        // MEASURED before the port: the seam's piece above the step bounds the side once but
        // keeps both seam p-curves, and the fillet of the top/cut edge ending on it is INVALID
        // at r = 0.3, 0.5 and 1 (valid with the seam turned 90 degrees away).
        let json = r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"cylinder","radius":5,"height":10},"b":{"kind":"box","dx":10,"dy":10,"dz":10,"xform":[1,0,0,3, 0,1,0,-10, 0,0,1,5, 0,0,0,1]}}"#;
        let brep = replay_recipe(json.as_bytes(), 0).expect("stepped cylinder replays");
        for radius in [0.3, 0.5, 1.0] {
            let [_, lone, filleted] = cleanup_probe(&brep, radius);
            assert_eq!(lone, 0.0, "a seam edge used once keeps two p-curves");
            assert_eq!(
                filleted, 1.0,
                "fillet r={radius} of the top/cut edge is not valid"
            );
        }
        // The raw builder result (no merge, no cleanup) is the defect itself: the fixture can
        // fail.
        let raw = json.replace(
            r#""op":"DIFFERENCE","#,
            r#""op":"DIFFERENCE","merge_coplanar":false,"#,
        );
        let raw = replay_recipe(raw.as_bytes(), 0).expect("raw stepped cylinder replays");
        assert!(cleanup_probe(&raw, 0.5)[1] > 0.0);
    }

    #[test]
    fn boolean_cleanup_removes_internal_edges_that_bound_nothing() {
        // mitcad#1371: a box fused with a triangular prism whose ridge (5, 2..8, 10) lies on the
        // box's top face. MEASURED before the port: the ridge stays an INTERNAL edge of the
        // merged top face, through UnifySameDomain.
        let prism = r#"{"kind":"polyhedron","vertices":[[2,2,5],[8,2,5],[5,2,10],[2,8,5],[8,8,5],[5,8,10]],"faces":[[[1,3,2]],[[4,5,6]],[[1,2,5,4]],[[2,3,6,5]],[[3,1,4,6]]]}"#;
        let json = format!(
            r#"{{"kind":"boolean","op":"UNION","a":{{"kind":"box","dx":10,"dy":10,"dz":10}},"b":{prism}}}"#
        );
        let brep = replay_recipe(json.as_bytes(), 0).expect("box UNION prism replays");
        let [internal, _, filleted] = cleanup_probe(&brep, 1.0);
        assert_eq!(internal, 0.0, "an internal edge bounding no face stayed");
        assert_eq!(filleted, 1.0);
        let raw = json.replace(
            r#""op":"UNION","#,
            r#""op":"UNION","merge_coplanar":false,"#,
        );
        let raw = replay_recipe(raw.as_bytes(), 0).expect("raw box UNION prism replays");
        assert!(cleanup_probe(&raw, 1.0)[0] > 0.0);
    }

    #[test]
    fn boolean_merge_coplanar_flag_selects_unification() {
        let merged = union("");
        assert_eq!(merged, union(r#","merge_coplanar":true"#));
        let raw = union(r#","merge_coplanar":false"#);
        assert_ne!(merged, raw);
        // The raw builder result carries the extra seam faces, so it serializes larger.
        assert!(
            raw.len() > merged.len(),
            "{} vs {}",
            raw.len(),
            merged.len()
        );
        let bad =
            format!(r#"{{"kind":"boolean","op":"UNION","a":{BOX},"b":{BOX},"merge_coplanar":1}}"#);
        let r = refusal(&bad);
        assert_eq!(r.code, ERROR_RECIPE_REFUSED);
        assert!(r.detail.contains("must be true or false"), "{}", r.detail);
    }

    /// A closed planar loop of `n` cubic Bezier spans around a wavy circle, as one
    /// serialized curve per span (the shape `face_loops` gives a many-edge profile).
    fn wavy_bezier_loop(n: usize) -> String {
        let point = |k: usize| {
            let t = std::f64::consts::TAU * k as f64 / n as f64;
            let r = 20.0 + 3.0 * (7.0 * t).dsin();
            let dr = 21.0 * (7.0 * t).dcos();
            let (s, c) = t.dsin_cos();
            ([r * c, r * s], [dr * c - r * s, dr * s + r * c])
        };
        let h = std::f64::consts::TAU / n as f64 / 3.0;
        let spans: Vec<String> = (0..n)
            .map(|k| {
                let (a, da) = point(k);
                let (b, db) = point((k + 1) % n);
                format!(
                    r#"{{"ctype":"nurbs","degree":3,"poles":[[{},{},0],[{},{},0],[{},{},0],[{},{},0]],"weights":[1,1,1,1],"knots":[0,0,0,1,1,1],"periodic":false}}"#,
                    a[0],
                    a[1],
                    a[0] + h * da[0],
                    a[1] + h * da[1],
                    b[0] - h * db[0],
                    b[1] - h * db[1],
                    b[0],
                    b[1]
                )
            })
            .collect();
        format!("[{}]", spans.join(","))
    }

    #[test]
    fn planar_prism_validates_the_face_not_every_side_face_pair() {
        // A 386-edge planar profile: the pairwise side-face interference test took
        // seconds here (MEASURED ~1 s at 193 edges); checking the planar base is exact
        // and fast, because a planar face swept off its plane cannot fold.
        let json = format!(
            r#"{{"kind":"prism","a":{{"kind":"planar_face","loops":[{}]}},"dir":[0,0,10],"solid":true}}"#,
            wavy_bezier_loop(386)
        );
        let mut best = std::time::Duration::MAX;
        for _ in 0..3 {
            let start = std::time::Instant::now();
            replay_recipe(json.as_bytes(), 0).expect("the many-edge planar prism replays");
            best = best.min(start.elapsed());
        }
        assert!(
            best < std::time::Duration::from_millis(1500),
            "planar prism replay took {best:?}"
        );
    }

    #[test]
    fn planar_prism_still_refuses_a_self_intersecting_profile() {
        let bow = r#"{"ctype":"polyline","points":[[0,0,0],[10,10,0],[10,0,0],[0,10,0],[0,0,0]]}"#;
        for dir in ["[0,0,5]", "[3,1,5]"] {
            let json = format!(
                r#"{{"kind":"prism","a":{{"kind":"planar_face","loops":[[{bow}]]}},"dir":{dir},"solid":true}}"#
            );
            let r = replay_recipe(json.as_bytes(), 0).expect_err("a bow-tie must not extrude");
            assert_eq!(r.code, crate::ERROR_POLICY_REFUSED, "{dir}: {}", r.detail);
        }
        // A 2e-7 micro-edge: only the small-edge test (not BRepCheck) refuses it, exactly
        // as the full solid check did, so the fast route must still test the base face.
        let micro = r#"{"ctype":"polyline","points":[[0,0,0],[10,0,0],[10,2e-7,0],[10,10,0],[0,10,0],[0,0,0]]}"#;
        let json = format!(
            r#"{{"kind":"prism","a":{{"kind":"planar_face","loops":[[{micro}]]}},"dir":[0,0,5],"solid":true}}"#
        );
        let r = replay_recipe(json.as_bytes(), 0).expect_err("a micro-edge profile");
        assert_eq!(r.code, crate::ERROR_POLICY_REFUSED, "{}", r.detail);
    }

    #[test]
    fn curved_prism_keeps_the_full_interference_check() {
        // A half-cylinder face swept 3 along x overlaps its own copy: only the full
        // side-face test sees that, so a non-planar base must never take the fast route.
        let arc = r#"{"ctype":"arc","center":[0,0,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":5,"start":0,"end":3.141592653589793}"#;
        let face =
            format!(r#"{{"kind":"extrusion","profile":{arc},"dir":[0,0,10],"solid":false}}"#);
        replay_recipe(face.as_bytes(), 0).expect("the half-cylinder face replays");
        let json = format!(r#"{{"kind":"prism","a":{face},"dir":[3,0,0],"solid":true}}"#);
        let r = replay_recipe(json.as_bytes(), 0).expect_err("a folding curved prism");
        assert_eq!(r.code, crate::ERROR_POLICY_REFUSED, "{}", r.detail);
    }

    #[test]
    fn legacy_intersect_op_replays_as_intersection() {
        // Historical saves recorded "INTERSECT"; they must rebuild the same solid as
        // "INTERSECTION", not be refused.
        let ball = r#"{"kind":"sphere","radius":1}"#;
        let legacy = format!(r#"{{"kind":"boolean","op":"INTERSECT","a":{BOX},"b":{ball}}}"#);
        let modern = format!(r#"{{"kind":"boolean","op":"INTERSECTION","a":{BOX},"b":{ball}}}"#);
        let old = replay_recipe(legacy.as_bytes(), 0).expect("legacy INTERSECT replays");
        let new = replay_recipe(modern.as_bytes(), 0).expect("INTERSECTION replays");
        assert_eq!(old, new, "legacy alias must give the identical exact solid");
    }

    #[test]
    fn disjoint_intersection_is_refused_not_empty() {
        let far = r#"{"kind":"sphere","radius":1,"xform":[1,0,0,500, 0,1,0,0, 0,0,1,0, 0,0,0,1]}"#;
        let json = format!(r#"{{"kind":"boolean","op":"INTERSECTION","a":{BOX},"b":{far}}}"#);
        let r = replay_recipe(json.as_bytes(), 0).expect_err("disjoint intersection");
        assert_eq!(r.code, ERROR_KERNEL_FAILURE);
        assert!(r.detail.contains("no solid"), "{}", r.detail);
    }

    #[test]
    fn runaway_depth_is_refused() {
        let mut json = String::from(r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        for _ in 0..=MAX_RECIPE_DEPTH {
            json = format!(
                r#"{{"kind":"boolean","op":"UNION","a":{json},"b":{{"kind":"sphere","radius":1}}}}"#
            );
        }
        assert!(refusal(&json).detail.contains("nested deeper than 64"));
    }

    /// A value of exactly the type `ty` declares (the replay never reads it: these tests
    /// exercise the key gate only, which runs before any kind-specific parsing).
    fn sample(ty: KeyType) -> Value {
        match ty {
            KeyType::Number | KeyType::NumberOrNull => Value::from(1.5),
            KeyType::Integer => Value::from(1),
            KeyType::Flag | KeyType::BoolOrNull | KeyType::Draft => Value::Bool(true),
            KeyType::Str | KeyType::StrOrNull => Value::from("x"),
            KeyType::List | KeyType::ListOrNull => Value::Array(vec![]),
            KeyType::Dict | KeyType::DictOrAll => Value::Object(Map::new()),
        }
    }

    /// A value of the wrong type for `ty`.
    fn wrong(ty: KeyType) -> Value {
        match ty {
            KeyType::Str | KeyType::StrOrNull | KeyType::List | KeyType::ListOrNull => {
                Value::from(7)
            }
            KeyType::Dict | KeyType::DictOrAll => Value::from("not a dict"),
            KeyType::Integer => Value::from(1.5),
            _ => Value::from("seven"),
        }
    }

    fn full(kind: &str) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("kind".into(), Value::from(kind));
        map.insert("xform".into(), Value::Null);
        for spec in schema(kind).unwrap() {
            map.insert(spec.key.into(), sample(spec.ty));
        }
        map
    }

    #[test]
    fn every_native_kind_declares_its_keys() {
        let declared: Vec<&str> = RECIPE_SCHEMAS.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            declared, NATIVE_KINDS,
            "schema table and NATIVE_KINDS diverge"
        );
        for (kind, keys) in RECIPE_SCHEMAS {
            for (i, spec) in keys.iter().enumerate() {
                assert!(
                    !["kind", "xform"].contains(&spec.key)
                        && keys[..i].iter().all(|s| s.key != spec.key),
                    "{kind}: duplicate or reserved key {}",
                    spec.key
                );
            }
        }
    }

    #[test]
    fn every_declared_key_is_accepted_and_its_type_enforced() {
        for (kind, keys) in RECIPE_SCHEMAS {
            check_recipe_keys(kind, &full(kind)).unwrap_or_else(|r| panic!("{kind}: {r:?}"));
            for spec in *keys {
                let mut map = full(kind);
                map.insert(spec.key.into(), wrong(spec.ty));
                let r = check_recipe_keys(kind, &map).expect_err(spec.key);
                assert_eq!(r.code, ERROR_RECIPE_REFUSED);
                let name = format!("the {kind:?} recipe's '{}'", spec.key);
                assert!(
                    r.detail.contains(&name),
                    "{kind}/{}: {}",
                    spec.key,
                    r.detail
                );
                if !spec.required {
                    // An optional key may be left out entirely.
                    let mut map = full(kind);
                    map.remove(spec.key);
                    check_recipe_keys(kind, &map).unwrap();
                }
            }
        }
    }

    #[test]
    fn unknown_key_is_refused_by_name_for_every_kind() {
        for (kind, _) in RECIPE_SCHEMAS {
            let mut map = full(kind);
            map.insert("zz_future_option".into(), Value::Bool(true));
            let r = check_recipe_keys(kind, &map).expect_err(kind);
            assert_eq!(r.code, ERROR_RECIPE_REFUSED);
            let name = format!("recipe kind {kind:?} has unsupported key 'zz_future_option'");
            assert!(r.detail.contains(&name), "{}", r.detail);
        }
    }

    #[test]
    fn options_from_other_producers_are_refused_through_replay() {
        // Keys newer/other producers record but native replay does not implement: each
        // used to be silently ignored and rebuilt a DIFFERENT solid after reload.
        let rail = r#"{"ctype":"line","a":[0,0,0],"b":[0,0,10]}"#;
        let square =
            r#"[[{"ctype":"polyline","points":[[0,0,0],[1,0,0],[1,1,0],[0,1,0],[0,0,0]]}]]"#;
        let face = format!(r#"{{"kind":"planar_face","loops":{square}}}"#);
        for (json, kind, key) in [
            // `cap`, `inner_radius` and `inner_end_radius` are implemented since PR #290;
            // a pipe option replay still does not implement must stay refused by name.
            (
                format!(r#"{{"kind":"pipe","rail":{rail},"radius":1,"cap":"Round","thick":true}}"#),
                "pipe",
                "thick",
            ),
            (
                format!(
                    r#"{{"kind":"prism","a":{face},"dir":[0,0,1],"split_at_tangents":true,"taper":true}}"#
                ),
                "prism",
                "taper",
            ),
            (
                format!(
                    r#"{{"kind":"sweep1","rail":{rail},"section":{rail},"binormal":null,"closed":true}}"#
                ),
                "sweep1",
                "closed",
            ),
            (
                format!(r#"{{"kind":"planar_face","loops":{square},"shrink":true,"trim":true}}"#),
                "planar_face",
                "trim",
            ),
            (
                format!(
                    r#"{{"kind":"split_piece","a":{face},"curves":[],"signature":{{}},"shrink":true,"trim":true}}"#
                ),
                "split_piece",
                "trim",
            ),
            // Nested operands are checked too, at any depth.
            (
                format!(
                    r#"{{"kind":"boolean","op":"UNION","a":{BOX},"b":{{"kind":"fillet","size":0.1,"a":{{"kind":"box","dx":1,"dy":1,"dz":1,"rounded":true}}}}}}"#
                ),
                "box",
                "rounded",
            ),
        ] {
            let r = refusal(&json);
            assert_eq!(r.code, ERROR_RECIPE_REFUSED, "{json}");
            let name = format!("recipe kind {kind:?} has unsupported key '{key}'");
            assert!(r.detail.contains(&name), "{json}: {}", r.detail);
        }
        let r = refusal(&format!(
            r#"{{"kind":"pipe","rail":{rail},"radius":1,"segments":8}}"#
        ));
        assert!(
            r.detail.contains(
                "accepts only required (kind, rail, radius) and optional (xform, end_radius, blend, cap, inner_radius, inner_end_radius, stations)"
            ),
            "{}",
            r.detail
        );
        // The same planar face without the unknown key does replay.
        replay_recipe(face.as_bytes(), 0).expect("plain planar face replays");
    }

    #[test]
    fn frozen_cap_and_join_snapshots_are_checked_and_bound() {
        // A frozen snapshot with an unknown key, and a snapshot with no binding version.
        let master = |extra: &str| {
            format!(r#"{{"kind":"native_master","encoding":"OCCT BinTools","data":"AAAA"{extra}}}"#)
        };
        let join = format!(
            r#"{{"kind":"join_exact","version":1,"tolerance":0.001,"operands":[{BOX},{BOX}],"result":{}}}"#,
            master(r#","units":"mm""#)
        );
        let r = refusal(&join);
        assert!(
            r.detail
                .contains("recipe kind \"native_master\" has unsupported key 'units'"),
            "{}",
            r.detail
        );
        let cap = format!(r#"{{"kind":"cap","a":{BOX},"result":{}}}"#, master(""));
        let r = replay_recipe(cap.as_bytes(), REPLAY_FLAG_SUPERVISED).expect_err("unbound cap");
        assert!(r.detail.contains("no 'version'"), "{}", r.detail);
    }

    #[test]
    fn similarity_classification_matches_python() {
        let id = [
            1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ];
        assert!(is_similarity(&id, 1e-12));
        let uniform = [
            2., 0., 0., 5., 0., 2., 0., 0., 0., 0., 2., 0., 0., 0., 0., 1.,
        ];
        assert!(is_similarity(&uniform, 1e-12));
        let mirror = [
            -1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ];
        assert!(is_similarity(&mirror, 1e-12));
        let stretch = [
            2., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ];
        assert!(!is_similarity(&stretch, 1e-12));
        let shear = [
            1., 0.5, 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ];
        assert!(!is_similarity(&shear, 1e-12));
    }

    #[test]
    fn bevel_schema_accepts_trim_and_join_flag() {
        for kind in ["fillet", "chamfer"] {
            let ok_false: Value = serde_json::from_str(&format!(
                r#"{{"kind":"{kind}","a":{BOX},"size":1.0,"trim_and_join":false}}"#
            ))
            .unwrap();
            check_recipe_keys(kind, ok_false.as_object().unwrap())
                .expect("boolean trim_and_join=false must be accepted");

            let ok_true: Value = serde_json::from_str(&format!(
                r#"{{"kind":"{kind}","a":{BOX},"size":1.0,"trim_and_join":true}}"#
            ))
            .unwrap();
            check_recipe_keys(kind, ok_true.as_object().unwrap())
                .expect("boolean trim_and_join=true must be accepted");

            let bad: Value = serde_json::from_str(&format!(
                r#"{{"kind":"{kind}","a":{BOX},"size":1.0,"trim_and_join":"no"}}"#
            ))
            .unwrap();
            let err = check_recipe_keys(kind, bad.as_object().unwrap())
                .expect_err("non-boolean trim_and_join must be refused");
            assert!(
                err.detail.contains("trim_and_join"),
                "refusal should name trim_and_join: {}",
                err.detail
            );
        }
    }

    #[test]
    fn reverse_schema_and_replay_contracts() {
        extern "C" {
            fn narwhal_occt_adapter_inspect_face_mid_normal(
                input: *const u8,
                length: usize,
                normal_xyz: *mut f64,
                orientation: *mut i32,
            ) -> i32;
            fn narwhal_occt_adapter_inspect_edge_endpoints(
                input: *const u8,
                length: usize,
                endpoints_xyz: *mut f64,
            ) -> i32;
            fn narwhal_occt_adapter_make_reverse_fixture(
                kind: u32,
                output: *mut u8,
                capacity: usize,
                required: *mut usize,
            ) -> i32;
        }
        let face_mid_normal = |bytes: &[u8]| -> ([f64; 3], i32) {
            let mut normal = [0.0f64; 3];
            let mut orientation = 0i32;
            let status = unsafe {
                narwhal_occt_adapter_inspect_face_mid_normal(
                    bytes.as_ptr(),
                    bytes.len(),
                    normal.as_mut_ptr(),
                    &mut orientation,
                )
            };
            assert_eq!(status, ADAPTER_OK, "inspect_face_mid_normal failed");
            (normal, orientation)
        };
        let edge_endpoints = |bytes: &[u8]| -> ([f64; 3], [f64; 3]) {
            let mut pts = [0.0f64; 6];
            let status = unsafe {
                narwhal_occt_adapter_inspect_edge_endpoints(
                    bytes.as_ptr(),
                    bytes.len(),
                    pts.as_mut_ptr(),
                )
            };
            assert_eq!(status, ADAPTER_OK, "inspect_edge_endpoints failed");
            ([pts[0], pts[1], pts[2]], [pts[3], pts[4], pts[5]])
        };
        let reverse_fixture = |kind: u32| -> Vec<u8> {
            let mut required = 0usize;
            let status = unsafe {
                narwhal_occt_adapter_make_reverse_fixture(kind, ptr::null_mut(), 0, &mut required)
            };
            assert!(
                status == ADAPTER_OK || status == ADAPTER_BUFFER_TOO_SMALL,
                "make_reverse_fixture({kind}) size pass failed ({status})"
            );
            let mut out = vec![0u8; required];
            let status = unsafe {
                narwhal_occt_adapter_make_reverse_fixture(
                    kind,
                    out.as_mut_ptr(),
                    out.len(),
                    &mut required,
                )
            };
            assert_eq!(status, ADAPTER_OK, "make_reverse_fixture({kind}) failed");
            assert_eq!(required, out.len());
            out
        };
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let dist = |a: [f64; 3], b: [f64; 3]| {
            ((a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
        };

        let open_arc = r#"{"kind":"extrusion","profile":{"ctype":"arc","center":[0,0,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":4.0,"start":0.0,"end":1.5707963267948966},"dir":[0,0,4],"solid":false}"#;
        let ok: Value =
            serde_json::from_str(&format!(r#"{{"kind":"reverse","a":{open_arc}}}"#)).unwrap();
        check_recipe_keys("reverse", ok.as_object().unwrap()).expect("reverse schema accepts 'a'");

        let bad_key: Value = serde_json::from_str(&format!(
            r#"{{"kind":"reverse","a":{open_arc},"extra":true}}"#
        ))
        .unwrap();
        let err = check_recipe_keys("reverse", bad_key.as_object().unwrap())
            .expect_err("unknown key on reverse must be refused");
        assert!(err.detail.contains("extra"), "{}", err.detail);

        let missing = refusal(r#"{"kind":"reverse"}"#);
        assert!(missing.detail.contains("'a'"), "{}", missing.detail);

        // Open face: single reverse must flip both face orientation and mid-UV unit normal;
        // double reverse must restore the original orientation and normal.
        let orig_face = replay_recipe(open_arc.as_bytes(), 0).expect("open surface replays");
        let once_face = replay_recipe(
            format!(r#"{{"kind":"reverse","a":{open_arc}}}"#).as_bytes(),
            0,
        )
        .expect("open surface reverse replays");
        let twice_face = replay_recipe(
            format!(r#"{{"kind":"reverse","a":{{"kind":"reverse","a":{open_arc}}}}}"#).as_bytes(),
            0,
        )
        .expect("double reverse replays");
        let (orig_n, orig_ori) = face_mid_normal(&orig_face);
        let (once_n, once_ori) = face_mid_normal(&once_face);
        let (twice_n, twice_ori) = face_mid_normal(&twice_face);
        assert_eq!(
            once_ori, -orig_ori,
            "reversed face must have opposite orientation"
        );
        assert!(
            dot(orig_n, once_n) < -0.999,
            "reversed face mid-UV normal must oppose operand: orig={orig_n:?}, once={once_n:?}"
        );
        assert_eq!(
            twice_ori, orig_ori,
            "double-reversed face must restore orientation"
        );
        assert!(
            dot(orig_n, twice_n) > 0.999,
            "double-reversed face mid-UV normal must match operand: orig={orig_n:?}, twice={twice_n:?}"
        );

        // Open edge: single reverse must swap start and end points; double reverse restores them.
        let orig_edge = reverse_fixture(0);
        let edge_b64 = base64::engine::general_purpose::STANDARD.encode(&orig_edge);
        let edge_master = format!(r#"{{"kind":"native_master","data":"{edge_b64}"}}"#);
        let once_edge = replay_recipe(
            format!(r#"{{"kind":"reverse","a":{edge_master}}}"#).as_bytes(),
            0,
        )
        .expect("open edge reverse replays");
        let twice_edge = replay_recipe(
            format!(r#"{{"kind":"reverse","a":{{"kind":"reverse","a":{edge_master}}}}}"#)
                .as_bytes(),
            0,
        )
        .expect("double edge reverse replays");
        let (orig_s, orig_e) = edge_endpoints(&orig_edge);
        let (once_s, once_e) = edge_endpoints(&once_edge);
        let (twice_s, twice_e) = edge_endpoints(&twice_edge);
        assert!(
            dist(orig_s, orig_e) > 1.0,
            "test edge must have distinct endpoints"
        );
        assert!(
            dist(once_s, orig_e) < 1e-9 && dist(once_e, orig_s) < 1e-9,
            "reversed edge must swap endpoints: orig=({orig_s:?},{orig_e:?}), once=({once_s:?},{once_e:?})"
        );
        assert!(
            dist(twice_s, orig_s) < 1e-9 && dist(twice_e, orig_e) < 1e-9,
            "double-reversed edge must restore endpoints: orig=({orig_s:?},{orig_e:?}), twice=({twice_s:?},{twice_e:?})"
        );

        // Closed solid and closed shell must be refused by named policy reasons.
        let solid_err = replay_recipe(format!(r#"{{"kind":"reverse","a":{BOX}}}"#).as_bytes(), 0)
            .expect_err("closed solid reverse must be refused");
        assert_eq!(solid_err.code, crate::ERROR_POLICY_REFUSED);
        assert!(
            solid_err.detail.contains("closed solid"),
            "{}",
            solid_err.detail
        );

        let shell_bytes = reverse_fixture(1);
        let shell_b64 = base64::engine::general_purpose::STANDARD.encode(&shell_bytes);
        let shell_err = replay_recipe(
            format!(r#"{{"kind":"reverse","a":{{"kind":"native_master","data":"{shell_b64}"}}}}"#)
                .as_bytes(),
            0,
        )
        .expect_err("closed shell reverse must be refused");
        assert_eq!(shell_err.code, crate::ERROR_POLICY_REFUSED);
        assert!(
            shell_err.detail.contains("closed shell"),
            "{}",
            shell_err.detail
        );
    }

    const SAMPLES: usize = 1000;

    struct Edge {
        range: [f64; 2],
        points: Vec<[f64; 3]>,
        degree: i32,
        /// Distinct knots strictly inside `range`, with their multiplicities.
        interior: Vec<(f64, i32)>,
    }

    /// Profiles are built on the wire list; a `degree` operand is a shape on the stack.
    fn push_curve_shape(replay: &Replay, json: &str, name: &str) {
        extern "C" {
            fn narwhal_occt_adapter_replay_pack(
                context: *mut c_void,
                count: usize,
                source: u32,
            ) -> i32;
        }
        let profile: Value = serde_json::from_str(json).unwrap();
        crate::recipe_profiles::push_curve(replay, &profile).expect(name);
        let status = unsafe { narwhal_occt_adapter_replay_pack(replay.0, 1, 1) };
        assert_eq!(status, ADAPTER_OK, "{name}: pack");
    }

    fn inspect_edge(replay: &Replay) -> Edge {
        extern "C" {
            fn narwhal_occt_adapter_replay_inspect_edge_fixture(
                context: *mut c_void,
                range: *mut f64,
                points: *mut f64,
                count: usize,
                degree: *mut i32,
                knots: *mut f64,
                mults: *mut i32,
                capacity: usize,
                knot_count: *mut usize,
            ) -> i32;
        }
        let mut range = [0.0f64; 2];
        let mut points = vec![[0.0f64; 3]; SAMPLES];
        let (mut degree, mut count) = (0i32, 0usize);
        let (mut knots, mut mults) = ([0.0f64; 32], [0i32; 32]);
        let status = unsafe {
            narwhal_occt_adapter_replay_inspect_edge_fixture(
                replay.0,
                range.as_mut_ptr(),
                points.as_mut_ptr().cast::<f64>(),
                SAMPLES,
                &mut degree,
                knots.as_mut_ptr(),
                mults.as_mut_ptr(),
                knots.len(),
                &mut count,
            )
        };
        assert_eq!(status, ADAPTER_OK, "inspect_edge");
        let interior = (0..count)
            .filter(|&i| knots[i] > range[0] + 1e-9 && knots[i] < range[1] - 1e-9)
            .map(|i| (knots[i], mults[i]))
            .collect();
        Edge {
            range,
            points,
            degree,
            interior,
        }
    }

    extern "C" {
        fn narwhal_occt_adapter_replay_degree_wire_fixture(
            context: *mut c_void,
            kind: u32,
            count: *mut usize,
        ) -> i32;
    }

    #[test]
    fn degree_raise_refuses_an_out_of_order_wire_without_dropping_edges() {
        let replay = Replay::new(false).unwrap();
        let mut count = 0;
        assert_eq!(
            unsafe { narwhal_occt_adapter_replay_degree_wire_fixture(replay.0, 1, &mut count) },
            ADAPTER_OK
        );
        assert_eq!(count, 3);
        assert_ne!(
            unsafe { narwhal_occt_adapter_replay_increase_degree(replay.0, 5) },
            ADAPTER_OK
        );
        assert_eq!(
            unsafe { narwhal_occt_adapter_replay_degree_wire_fixture(replay.0, 2, &mut count) },
            ADAPTER_OK
        );
        assert_eq!(count, 3, "refusal must leave the original wire intact");
    }

    fn worst_distance(a: &Edge, b: &Edge) -> f64 {
        let gap = |(p, q): (&[f64; 3], &[f64; 3])| {
            ((p[0] - q[0]).dpowi(2) + (p[1] - q[1]).dpowi(2) + (p[2] - q[2]).dpowi(2)).sqrt()
        };
        a.points.iter().zip(&b.points).map(gap).fold(0.0, f64::max)
    }

    /// A real-kernel raise keeps the point at EVERY parameter, the range and the knots, for a
    /// plain, a rational and a trimmed rational B-spline (#507).
    #[test]
    fn degree_raise_keeps_every_parameter_range_and_knot() {
        extern "C" {
            fn narwhal_occt_adapter_replay_trim_edge_fixture(
                context: *mut c_void,
                first: f64,
                last: f64,
            ) -> i32;
        }
        let plain = r#"{"ctype":"nurbs","degree":3,"poles":[[0,0,0],[1,2,0.25],[2,-1,0.5],[3,1.5,-0.5],[4,0.5,1],[5,0,0]],"knots":[0,0,0,1,2,3,3,3]}"#;
        let rational = r#"{"ctype":"nurbs","degree":2,"poles":[[2,0,0],[2,2,1],[0,2,0],[-2,2,-1],[-2,0,0.5]],"weights":[1,0.7,1.3,0.6,1],"knots":[7,7,11,14,19,19]}"#;
        for (name, profile, trim, degree) in [
            ("plain", plain, None, 3),
            ("rational", rational, None, 2),
            ("trimmed rational", rational, Some((8.5, 16.25)), 2),
        ] {
            let replay = Replay::new(false).unwrap();
            push_curve_shape(&replay, profile, name);
            if let Some((first, last)) = trim {
                let status =
                    unsafe { narwhal_occt_adapter_replay_trim_edge_fixture(replay.0, first, last) };
                assert_eq!(status, ADAPTER_OK, "{name}: trim");
            }
            let before = inspect_edge(&replay);
            assert_eq!(before.degree, degree, "{name}");
            assert_eq!(before.interior.len(), 2, "{name}: {:?}", before.interior);
            if let Some((first, last)) = trim {
                assert_eq!(before.range, [first, last], "{name}");
            }

            let status = unsafe { narwhal_occt_adapter_replay_increase_degree(replay.0, 5) };
            assert_eq!(status, ADAPTER_OK, "{name}: raise");
            let after = inspect_edge(&replay);
            assert_eq!(after.degree, 5, "{name}");
            for (a, b) in after.range.iter().zip(&before.range) {
                assert!((a - b).abs() <= 1e-12, "{name}: {:?}", after.range);
            }
            assert_eq!(after.interior.len(), before.interior.len(), "{name}");
            for ((k, m), (k0, m0)) in after.interior.iter().zip(&before.interior) {
                assert!((k - k0).abs() <= 1e-12, "{name}: knot {k} was {k0}");
                assert_eq!(*m, m0 + 5 - degree, "{name}: multiplicity at {k}");
            }
            let worst = worst_distance(&before, &after);
            assert!(worst <= 1e-12, "{name}: moved by {worst:e}");

            let status = unsafe { narwhal_occt_adapter_replay_increase_degree(replay.0, 4) };
            assert_eq!(
                adapter_error(status),
                crate::ERROR_POLICY_REFUSED,
                "{name}: lowering is refused"
            );
            assert_eq!(
                inspect_edge(&replay).degree,
                5,
                "{name}: and changes nothing"
            );
        }
    }

    /// An analytic arc has no degree of its own: the raise makes a B-spline of the same exact
    /// circle between the same end points.
    #[test]
    fn degree_raise_keeps_an_analytic_arc_on_its_circle() {
        let arc = r#"{"ctype":"arc","center":[1,2,3],"normal":[0,0,1],"xaxis":[1,0,0],"radius":4.0,"start":0.25,"end":2.5}"#;
        let replay = Replay::new(false).unwrap();
        push_curve_shape(&replay, arc, "arc");
        let before = inspect_edge(&replay);
        let status = unsafe { narwhal_occt_adapter_replay_increase_degree(replay.0, 5) };
        assert_eq!(status, ADAPTER_OK);
        let after = inspect_edge(&replay);
        assert_eq!(after.degree, 5);
        for p in &after.points {
            let radius = ((p[0] - 1.0).dpowi(2) + (p[1] - 2.0).dpowi(2)).sqrt();
            assert!(
                (radius - 4.0).abs() <= 1e-12 && (p[2] - 3.0).abs() <= 1e-12,
                "{p:?}"
            );
        }
        for i in [0, SAMPLES - 1] {
            for (a, b) in after.points[i].iter().zip(&before.points[i]) {
                assert!((a - b).abs() <= 1e-12, "end point {i}");
            }
        }
    }

    #[test]
    fn degree_recipe_validates_schema_and_refuses_invalid_or_non_curve_operands() {
        let valid_shape: Value =
            serde_json::from_str(&format!(r#"{{"kind":"degree","a":{BOX},"degree":5}}"#)).unwrap();
        check_recipe_keys("degree", valid_shape.as_object().unwrap())
            .expect("degree schema accepts a + integer degree");

        for (json, needle) in [
            (r#"{"kind":"degree","degree":5}"#, "'a'"),
            (&format!(r#"{{"kind":"degree","a":{BOX}}}"#), "'degree'"),
            (
                &format!(r#"{{"kind":"degree","a":{BOX},"degree":0}}"#),
                "between 1 and 25",
            ),
            (
                &format!(r#"{{"kind":"degree","a":{BOX},"degree":26}}"#),
                "between 1 and 25",
            ),
            (
                &format!(r#"{{"kind":"degree","a":{BOX},"degree":5}}"#),
                "non-curve",
            ),
        ] {
            let r = refusal(json);
            assert_eq!(r.code, ERROR_RECIPE_REFUSED, "{json}");
            assert!(
                r.detail.contains(needle),
                "{json}: expected {needle:?} in {}",
                r.detail
            );
        }
    }
}

#[cfg(test)]
mod general_transform_tests {
    use super::*;
    use narwhal_detmath::DetMath;

    /// [valid, solids, airtight, faces, plane, cylinder, cone, sphere, torus, bezier, bspline, ...]
    fn facts(bytes: &[u8]) -> [u64; 15] {
        let mut out = [0u64; 15];
        let status = unsafe {
            crate::exact_conversion::narwhal_geometry_core_shape_facts_v1(
                bytes.as_ptr(),
                bytes.len(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        out
    }

    const STRETCH: [f64; 16] = [
        2., 0., 0., 1., 0., 1., 0., 2., 0., 0., 1., 3., 0., 0., 0., 1.,
    ];

    /// The faces of a turned box under a stretch are general parallelograms, which OCCT's own
    /// converter declines; planes stay planes.
    #[test]
    fn a_turned_box_stays_six_planes_under_a_stretch() {
        for (degrees, tilt) in [(15f64, 40f64), (33.0, 71.0), (62.0, 8.0)] {
            let (s, c) = (degrees.to_radians().dsin(), degrees.to_radians().dcos());
            let (t, d) = (tilt.to_radians().dsin(), tilt.to_radians().dcos());
            let turn = [
                c,
                -s * d,
                s * t,
                12.3,
                s,
                c * d,
                -c * t,
                -4.56,
                0.,
                t,
                d,
                7.89,
                0.,
                0.,
                0.,
                1.,
            ];
            let mut stretch = turn;
            for row in 0..3 {
                stretch[4 * row] *= 1.7;
                stretch[4 * row + 2] *= 0.6;
            }
            let recipe = serde_json::json!({"kind": "box", "dx": 20.1, "dy": 10.3, "dz": 5.7,
                "xform": turn.to_vec()});
            let turned = replay_recipe(recipe.to_string().as_bytes(), 0).unwrap();
            let stretched = general_transform(&turned, &stretch, true).unwrap();
            let count = facts(&stretched);
            assert_eq!(&count[..5], &[1, 1, 1, 6, 6], "{degrees}/{tilt}: {count:?}");
            // det(stretch) = 1.7 * 0.6 times the closed form, and outward.
            let mut volume = [0f64; 5];
            let status = unsafe {
                crate::narwhal_geometry_core_volume_properties_v1(
                    stretched.as_ptr(),
                    stretched.len(),
                    1e-13,
                    0,
                    volume.as_mut_ptr(),
                )
            };
            assert_eq!(status, 0);
            let want = 20.1 * 10.3 * 5.7 * 1.7 * 0.6;
            assert!(
                (volume[0] / want - 1.0).abs() < 1e-9,
                "{} vs {want}",
                volume[0]
            );
        }
    }

    #[test]
    fn non_uniform_scale_stays_exact_and_recognises_analytic_faces() {
        let cube = replay_recipe(br#"{"kind":"box","dx":4,"dy":4,"dz":4}"#, 0).unwrap();
        // GTransform alone: six exact B-spline faces, still an airtight solid.
        let raw = facts(&general_transform(&cube, &STRETCH, false).unwrap());
        assert_eq!(&raw[..4], &[1, 1, 1, 6]);
        assert_eq!((raw[4], raw[10]), (0, 6), "{raw:?}");
        // Recognised: a stretched box is still {PLANE: 6}.
        let box6 = facts(&general_transform(&cube, &STRETCH, true).unwrap());
        assert_eq!(&box6[..5], &[1, 1, 1, 6, 6], "{box6:?}");
        // Each recognised plane is re-axed along its B-spline's own u, so the UNTRIMMED
        // surface the .3dm stores is the face itself, never a rotated square around it.
        let stretched = general_transform(&cube, &STRETCH, true).unwrap();
        let n = unsafe {
            crate::exact_conversion::narwhal_geometry_core_brep_description_v1(
                stretched.as_ptr(),
                stretched.len(),
                ptr::null_mut(),
                0,
            )
        };
        assert!(n > 0, "{n}");
        let mut text = vec![0u8; n as usize];
        unsafe {
            crate::exact_conversion::narwhal_geometry_core_brep_description_v1(
                stretched.as_ptr(),
                stretched.len(),
                text.as_mut_ptr(),
                text.len(),
            )
        };
        let text = String::from_utf8(text).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let at = lines.iter().position(|l| l.starts_with("faces ")).unwrap();
        let (lo, hi) = ([1., 2., 3.], [9., 6., 7.]);
        let mut surfaces = 0;
        for line in &lines[at + 1..] {
            let t: Vec<f64> = line.split(' ').filter_map(|w| w.parse().ok()).collect();
            // a surface line: flag, degrees, pole counts, poles..., knots
            if t.len() < 5 + 12 || t[3] < 2. || t[4] < 2. || 5. + 3. * t[3] * t[4] > t.len() as f64
            {
                continue;
            }
            surfaces += 1;
            let poles = (t[3] * t[4]) as usize;
            for p in t[5..5 + 3 * poles].chunks(3) {
                for k in 0..3 {
                    assert!(
                        p[k] >= lo[k] - 1e-9 && p[k] <= hi[k] + 1e-9,
                        "untrimmed plane pole {p:?} outside the face: {line}"
                    );
                }
            }
        }
        assert_eq!(surfaces, 6, "{text}");
        // A stretched cylinder: two planar caps and ONE smooth elliptic wall, never strips.
        let cylinder = replay_recipe(br#"{"kind":"cylinder","radius":3,"height":5}"#, 0).unwrap();
        let ell = facts(&general_transform(&cylinder, &STRETCH, true).unwrap());
        assert_eq!(&ell[..5], &[1, 1, 1, 3, 2], "{ell:?}");
        assert_eq!(ell[10], 1, "{ell:?}");
        // A rotation + translation + uniform scale is a similarity: BRepBuilderAPI_Transform
        // keeps the cylinder a CYLINDER even with recognition off (GTransform would make
        // every face a B-spline), and a mirror is a similarity too.
        let (c, s) = (0.6, 0.8);
        let turn = [c, -s, 0., 4., s, c, 0., -2., 0., 0., 1., 7., 0., 0., 0., 1.];
        let scaled = turn.map(|v| v * 2.0);
        let mut scaled = scaled;
        scaled[3] = 4.;
        scaled[7] = -2.;
        scaled[11] = 7.;
        scaled[15] = 1.;
        let mirror = [
            -1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
        ];
        for m in [turn, scaled, mirror] {
            let moved = facts(&general_transform(&cylinder, &m, false).unwrap());
            assert_eq!(moved[5], 1, "one CYLINDER face kept analytic: {moved:?}");
            assert_eq!(moved[4], 2, "two PLANE caps: {moved:?}");
        }
        // A singular matrix is refused by name.
        let mut flat = STRETCH;
        flat[5] = 0.;
        let err = general_transform(&cube, &flat, true).unwrap_err();
        assert!(err.detail.contains("flattens the solid"), "{}", err.detail);
        let mut detail = [0u8; 8];
        let bad = unsafe {
            narwhal_geometry_core_general_transform_v1(
                cube.as_ptr(),
                cube.len(),
                STRETCH.as_ptr(),
                2,
                ptr::null_mut(),
                0,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert_eq!(bad, crate::ERROR_INVALID_ARGUMENT);
    }
}
