// SPDX-License-Identifier: GPL-3.0-or-later
//! OURS: Bounded allowlist of non-interactive exact-CAD registry commands for
//! `narwhal_model` (`Action::Command`).
//!
//! Allowlist data, typed option validation (bool/number/enum/string), finite 3D
//! point checks, non-nil UUID object validation, deterministic construction
//! planning, and exact-representation receipt verification all live in Rust.
//! Unlisted commands, unknown options, wrong option types, missing/extra
//! points, NaN/Inf coordinates, and unexpected interactive prompts are refused
//! by name; no paths, shell, URLs, or faceted mesh fallbacks are permitted.

use crate::catalog;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    f64::consts::PI,
};

pub const MAX_COMMAND_POINTS: usize = 256;
pub const MAX_COMMAND_OBJECTS: usize = 64;
const MAX_COORD: f64 = 1e6;
const MAX_STRING_LEN: usize = 64;
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OptionType {
    Bool {
        default: bool,
    },
    Number {
        min: f64,
        min_exclusive: bool,
        max: f64,
    },
    Enum {
        choices: &'static [&'static str],
        default: &'static str,
    },
    String {
        min_len: usize,
        max_len: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OptionSpec {
    pub name: &'static str,
    pub required: bool,
    pub kind: OptionType,
    pub description: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpectedGeometryKind {
    ExactCurve,
    ExactPlanarSurface,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CommandSpec {
    pub name: &'static str,
    pub registry_key: &'static str,
    pub registry_module: &'static str,
    pub min_points: usize,
    pub max_points: usize,
    pub min_objects: usize,
    pub max_objects: usize,
    pub options: &'static [OptionSpec],
    pub expected_geometry: ExpectedGeometryKind,
    pub description: &'static str,
}

const PLANE_CHOICES: &[&str] = &["world_xy", "world_xz", "world_yz"];
const ARC_MODE_CHOICES: &[&str] = &["start_point", "center"];

const LINE_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        name: "both_sides",
        required: false,
        kind: OptionType::Bool { default: false },
        description: "Draw the line symmetrically on both sides of the start point.",
    },
    OptionSpec {
        name: "label",
        required: false,
        kind: OptionType::String {
            min_len: 1,
            max_len: MAX_STRING_LEN,
        },
        description: "Optional plain text command tag (no paths, URLs, or control characters).",
    },
];

const CIRCLE_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        name: "radius",
        required: true,
        kind: OptionType::Number {
            min: 0.0,
            min_exclusive: true,
            max: MAX_COORD,
        },
        description: "Positive circle radius in document units.",
    },
    OptionSpec {
        name: "plane",
        required: false,
        kind: OptionType::Enum {
            choices: PLANE_CHOICES,
            default: "world_xy",
        },
        description: "Construction plane orientation for the circle.",
    },
    OptionSpec {
        name: "vertical",
        required: false,
        kind: OptionType::Bool { default: false },
        description: "Orient the circle perpendicular to world XY (world XZ).",
    },
];

const POLYLINE_OPTIONS: &[OptionSpec] = &[OptionSpec {
    name: "closed",
    required: false,
    kind: OptionType::Bool { default: false },
    description: "Close the polyline back to its start point (requires at least 3 points).",
}];

const ARC_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        name: "mode",
        required: false,
        kind: OptionType::Enum {
            choices: ARC_MODE_CHOICES,
            default: "start_point",
        },
        description: "Arc point interpretation: [start, on_arc, end] or [center, start, end].",
    },
    OptionSpec {
        name: "clockwise",
        required: false,
        kind: OptionType::Bool { default: false },
        description: "Sweep clockwise in center mode (refused in start_point mode).",
    },
];

const PLANE_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        name: "plane",
        required: false,
        kind: OptionType::Enum {
            choices: PLANE_CHOICES,
            default: "world_xy",
        },
        description: "Axis-aligned construction plane for the planar surface.",
    },
    OptionSpec {
        name: "label",
        required: false,
        kind: OptionType::String {
            min_len: 1,
            max_len: MAX_STRING_LEN,
        },
        description: "Optional plain text command tag (no paths, URLs, or control characters).",
    },
];

/// Structured Rust allowlist of non-interactive exact-CAD registry commands.
pub const ALLOWLIST: &[CommandSpec] = &[
    CommandSpec {
        name: "Line",
        registry_key: "line",
        registry_module: "commands",
        min_points: 2,
        max_points: 2,
        min_objects: 0,
        max_objects: 0,
        options: LINE_OPTIONS,
        expected_geometry: ExpectedGeometryKind::ExactCurve,
        description: "Create one exact line segment from two distinct 3D points.",
    },
    CommandSpec {
        name: "Circle",
        registry_key: "circle",
        registry_module: "commands",
        min_points: 1,
        max_points: 1,
        min_objects: 0,
        max_objects: 0,
        options: CIRCLE_OPTIONS,
        expected_geometry: ExpectedGeometryKind::ExactCurve,
        description: "Create one exact closed planar circle from center point and radius.",
    },
    CommandSpec {
        name: "Polyline",
        registry_key: "polyline",
        registry_module: "commands",
        min_points: 2,
        max_points: MAX_COMMAND_POINTS,
        min_objects: 0,
        max_objects: 0,
        options: POLYLINE_OPTIONS,
        expected_geometry: ExpectedGeometryKind::ExactCurve,
        description: "Create one exact degree-1 polyline curve through 2..256 points.",
    },
    CommandSpec {
        name: "Arc",
        registry_key: "arc",
        registry_module: "commands",
        min_points: 3,
        max_points: 3,
        min_objects: 0,
        max_objects: 0,
        options: ARC_OPTIONS,
        expected_geometry: ExpectedGeometryKind::ExactCurve,
        description: "Create one exact circular arc from three non-collinear points.",
    },
    CommandSpec {
        name: "Plane",
        registry_key: "plane",
        registry_module: "commands",
        min_points: 2,
        max_points: 2,
        min_objects: 0,
        max_objects: 0,
        options: PLANE_OPTIONS,
        expected_geometry: ExpectedGeometryKind::ExactPlanarSurface,
        description: "Create one exact rectangular planar surface from two opposite corners.",
    },
];

pub fn lookup(name: &str) -> Option<&'static CommandSpec> {
    ALLOWLIST.iter().find(|spec| spec.name == name)
}

pub fn allowlisted_command_names() -> Vec<&'static str> {
    ALLOWLIST.iter().map(|spec| spec.name).collect()
}

fn contains_path_or_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("file://")
        || lower.contains("http://")
        || lower.contains("https://")
        || text.contains('\\')
        || text.contains('/')
        || text.contains("..")
    {
        return true;
    }
    let bytes = text.as_bytes();
    for pair in bytes.windows(2) {
        if let (Some(&drive), Some(&colon)) = (pair.first(), pair.get(1))
            && drive.is_ascii_alphabetic()
            && colon == b':'
        {
            return true;
        }
    }
    false
}

fn valid_string_option(text: &str, min_len: usize, max_len: usize) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.len() >= min_len
        && text.len() <= max_len
        && !text.chars().any(char::is_control)
        && !contains_path_or_url(text)
}

fn bool_option(options: &BTreeMap<String, Value>, name: &str, default: bool) -> bool {
    options
        .get(name)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

fn str_option<'a>(options: &'a BTreeMap<String, Value>, name: &str, default: &'a str) -> &'a str {
    options.get(name).and_then(Value::as_str).unwrap_or(default)
}

fn finite_bounded_point(p: &[f64; 3]) -> bool {
    p.iter().all(|c| c.is_finite() && c.abs() <= MAX_COORD)
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dist_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = sub(a, b);
    dot(d, d)
}

fn min_separation(tol: f64) -> f64 {
    let base = if tol.is_finite() && tol > 0.0 {
        tol
    } else {
        0.0
    };
    base.max(1e-9)
}

fn validate_options(
    spec: &CommandSpec,
    options: &BTreeMap<String, Value>,
    tol: f64,
) -> Result<(), &'static str> {
    for (key, value) in options {
        let opt = spec
            .options
            .iter()
            .find(|o| o.name == key)
            .ok_or("unknown_command_option")?;
        match opt.kind {
            OptionType::Bool { .. } => {
                if !value.is_boolean() {
                    return Err("invalid_command_option_type");
                }
            }
            OptionType::Number {
                min,
                min_exclusive,
                max,
            } => {
                let Some(num) = value.as_f64() else {
                    return Err("invalid_command_option_type");
                };
                if !num.is_finite() || num > max {
                    return Err("invalid_command_option_value");
                }
                if (min_exclusive && num <= min) || (!min_exclusive && num < min) {
                    return Err("invalid_command_option_value");
                }
                if min_exclusive && min == 0.0 && num <= min_separation(tol) {
                    return Err("invalid_command_option_value");
                }
            }
            OptionType::Enum { choices, .. } => {
                let Some(choice) = value.as_str() else {
                    return Err("invalid_command_option_type");
                };
                if !choices.contains(&choice) {
                    return Err("invalid_command_option_value");
                }
            }
            OptionType::String { min_len, max_len } => {
                let Some(text) = value.as_str() else {
                    return Err("invalid_command_option_type");
                };
                if !valid_string_option(text, min_len, max_len) {
                    return Err("invalid_command_option_value");
                }
            }
        }
    }
    for opt in spec.options {
        if opt.required && !options.contains_key(opt.name) {
            return Err("missing_command_option");
        }
    }
    if spec.name == "Circle"
        && bool_option(options, "vertical", false)
        && options
            .get("plane")
            .and_then(Value::as_str)
            .is_some_and(|p| p != "world_xy")
    {
        return Err("invalid_command_option_value");
    }
    if spec.name == "Arc"
        && str_option(options, "mode", "start_point") != "center"
        && bool_option(options, "clockwise", false)
    {
        return Err("invalid_command_option_value");
    }
    Ok(())
}

fn validate_points(
    spec: &CommandSpec,
    options: &BTreeMap<String, Value>,
    points: &[[f64; 3]],
    tol: f64,
) -> Result<(), &'static str> {
    if !points.iter().all(finite_bounded_point) {
        return Err("invalid_command_point");
    }
    let min_points = if spec.name == "Polyline" && bool_option(options, "closed", false) {
        3
    } else {
        spec.min_points
    };
    if points.len() < min_points {
        return Err("missing_command_point");
    }
    if points.len() > spec.max_points {
        return Err("unexpected_command_prompt");
    }
    let eps = min_separation(tol);
    let eps_sq = eps * eps;
    match spec.name {
        "Line" => {
            let (Some(p0), Some(p1)) = (points.first(), points.get(1)) else {
                return Err("missing_command_point");
            };
            if dist_sq(*p0, *p1) <= eps_sq {
                return Err("invalid_command_point");
            }
        }
        "Circle" => {
            if points.is_empty() {
                return Err("missing_command_point");
            }
        }
        "Polyline" => {
            if points.windows(2).any(|w| {
                let (Some(a), Some(b)) = (w.first(), w.get(1)) else {
                    return true;
                };
                dist_sq(*a, *b) <= eps_sq
            }) {
                return Err("invalid_command_point");
            }
            if bool_option(options, "closed", false)
                && let (Some(first), Some(last)) = (points.first(), points.last())
                && dist_sq(*first, *last) <= eps_sq
            {
                return Err("invalid_command_point");
            }
        }
        "Arc" => {
            resolve_arc_points(options, points, tol)?;
        }
        "Plane" => {
            resolve_plane_corners(options, points, tol)?;
        }
        _ => return Err("command_not_allowlisted"),
    }
    Ok(())
}

fn validate_objects(spec: &CommandSpec, objects: &[String]) -> Result<(), &'static str> {
    if objects.len() > MAX_COMMAND_OBJECTS {
        return Err("unexpected_command_prompt");
    }
    let mut seen = HashSet::with_capacity(objects.len());
    for id in objects {
        if !catalog::uuid(id) || id.eq_ignore_ascii_case(NIL_UUID) {
            return Err("invalid_command_object_id");
        }
        if !seen.insert(id.to_ascii_lowercase()) {
            return Err("duplicate_command_object");
        }
    }
    if objects.len() < spec.min_objects {
        return Err("missing_command_object");
    }
    if objects.len() > spec.max_objects {
        return Err("unexpected_command_prompt");
    }
    Ok(())
}

/// Strictly validate an `Action::Command` step, returning exact named refusal codes.
pub fn validate_command_action(
    name: &str,
    options: &BTreeMap<String, Value>,
    points: &[[f64; 3]],
    objects: &[String],
    tol: f64,
) -> Result<(), &'static str> {
    let spec = lookup(name).ok_or("command_not_allowlisted")?;
    validate_options(spec, options, tol)?;
    validate_points(spec, options, points, tol)?;
    validate_objects(spec, objects)?;
    Ok(())
}

fn resolve_arc_points(
    options: &BTreeMap<String, Value>,
    points: &[[f64; 3]],
    tol: f64,
) -> Result<[[f64; 3]; 3], &'static str> {
    let (Some(&p0), Some(&p1), Some(&p2)) = (points.first(), points.get(1), points.get(2)) else {
        return Err("missing_command_point");
    };
    let mode = str_option(options, "mode", "start_point");
    let clockwise = bool_option(options, "clockwise", false);
    let resolved = match mode {
        "start_point" => [p0, p1, p2],
        "center" => {
            let z = [0.0, 0.0, 1.0];
            let d0_raw = sub(p1, p0);
            let proj = dot(d0_raw, z);
            let d0 = [
                d0_raw[0] - proj * z[0],
                d0_raw[1] - proj * z[1],
                d0_raw[2] - proj * z[2],
            ];
            let r = dot(d0, d0).sqrt();
            let eps = min_separation(tol);
            if !r.is_finite() || r <= eps {
                return Err("invalid_command_point");
            }
            let u = [d0[0] / r, d0[1] / r, d0[2] / r];
            let v = cross(z, u);
            let de = sub(p2, p0);
            let du = dot(de, u);
            let dv = dot(de, v);
            let angle = dv.atan2(du).rem_euclid(2.0 * PI);
            if angle <= 1e-9 || (2.0 * PI - angle) <= 1e-9 || du.hypot(dv) <= eps {
                return Err("invalid_command_point");
            }
            let phi = if clockwise { angle - 2.0 * PI } else { angle };
            let sweep = |theta: f64| -> [f64; 3] {
                let (c, s) = (theta.cos(), theta.sin());
                [
                    p0[0] + r * (c * u[0] + s * v[0]),
                    p0[1] + r * (c * u[1] + s * v[1]),
                    p0[2] + r * (c * u[2] + s * v[2]),
                ]
            };
            [sweep(0.0), sweep(phi * 0.5), sweep(phi)]
        }
        _ => return Err("invalid_command_option_value"),
    };
    let e1 = sub(resolved[1], resolved[0]);
    let e2 = sub(resolved[2], resolved[0]);
    let c = cross(e1, e2);
    if !resolved.iter().all(finite_bounded_point) || dot(c, c) <= 1e-18 {
        return Err("invalid_command_point");
    }
    Ok(resolved)
}

fn resolve_plane_corners(
    options: &BTreeMap<String, Value>,
    points: &[[f64; 3]],
    tol: f64,
) -> Result<[[f64; 3]; 4], &'static str> {
    let (Some(&p0), Some(&p1)) = (points.first(), points.get(1)) else {
        return Err("missing_command_point");
    };
    let eps = min_separation(tol);
    let coplanar_tol = if tol.is_finite() && tol > 0.0 {
        tol.max(1e-6)
    } else {
        1e-6
    };
    match str_option(options, "plane", "world_xy") {
        "world_xy" => {
            if (p1[0] - p0[0]).abs() <= eps
                || (p1[1] - p0[1]).abs() <= eps
                || (p1[2] - p0[2]).abs() > coplanar_tol
            {
                return Err("invalid_command_point");
            }
            Ok([
                [p0[0], p0[1], p0[2]],
                [p1[0], p0[1], p0[2]],
                [p1[0], p1[1], p0[2]],
                [p0[0], p1[1], p0[2]],
            ])
        }
        "world_xz" => {
            if (p1[0] - p0[0]).abs() <= eps
                || (p1[2] - p0[2]).abs() <= eps
                || (p1[1] - p0[1]).abs() > coplanar_tol
            {
                return Err("invalid_command_point");
            }
            Ok([
                [p0[0], p0[1], p0[2]],
                [p1[0], p0[1], p0[2]],
                [p1[0], p0[1], p1[2]],
                [p0[0], p0[1], p1[2]],
            ])
        }
        "world_yz" => {
            if (p1[1] - p0[1]).abs() <= eps
                || (p1[2] - p0[2]).abs() <= eps
                || (p1[0] - p0[0]).abs() > coplanar_tol
            {
                return Err("invalid_command_point");
            }
            Ok([
                [p0[0], p0[1], p0[2]],
                [p0[0], p1[1], p0[2]],
                [p0[0], p1[1], p1[2]],
                [p0[0], p0[1], p1[2]],
            ])
        }
        _ => Err("invalid_command_option_value"),
    }
}

/// Produce a deterministic Rust-resolved construction plan for host SDK glue.
/// Python performs no option defaulting, geometry math, or validation here.
pub fn plan_command_action(
    name: &str,
    options: &BTreeMap<String, Value>,
    points: &[[f64; 3]],
    objects: &[String],
    tol: f64,
) -> Result<Value, &'static str> {
    validate_command_action(name, options, points, objects, tol)?;
    let tag = options
        .get("label")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match name {
        "Line" => {
            let (Some(&p0), Some(&p1)) = (points.first(), points.get(1)) else {
                return Err("missing_command_point");
            };
            let start = if bool_option(options, "both_sides", false) {
                [
                    2.0 * p0[0] - p1[0],
                    2.0 * p0[1] - p1[1],
                    2.0 * p0[2] - p1[2],
                ]
            } else {
                p0
            };
            if !finite_bounded_point(&start) {
                return Err("invalid_command_point");
            }
            Ok(json!({
                "kind": "line",
                "start": start,
                "end": p1,
                "tag": tag,
            }))
        }
        "Circle" => {
            let Some(&center) = points.first() else {
                return Err("missing_command_point");
            };
            let radius = options
                .get("radius")
                .and_then(Value::as_f64)
                .ok_or("missing_command_option")?;
            let plane = if bool_option(options, "vertical", false) {
                "world_xz"
            } else {
                str_option(options, "plane", "world_xy")
            };
            Ok(json!({
                "kind": "circle",
                "center": center,
                "radius": radius,
                "plane": plane,
            }))
        }
        "Polyline" => {
            let closed = bool_option(options, "closed", false);
            Ok(json!({
                "kind": "polyline",
                "points": points,
                "closed": closed,
            }))
        }
        "Arc" => {
            let [start, on_arc, end] = resolve_arc_points(options, points, tol)?;
            Ok(json!({
                "kind": "arc",
                "start": start,
                "on_arc": on_arc,
                "end": end,
            }))
        }
        "Plane" => {
            let corners = resolve_plane_corners(options, points, tol)?;
            Ok(json!({
                "kind": "planar_surface",
                "corners": corners,
                "tag": tag,
            }))
        }
        _ => Err("command_not_allowlisted"),
    }
}

fn aabb_of(points: &[[f64; 3]]) -> Option<[[f64; 3]; 2]> {
    let first = points.first()?;
    let mut lo = *first;
    let mut hi = *first;
    for p in points.iter().skip(1) {
        for i in 0..3 {
            if let (Some(l), Some(h), Some(&v)) = (lo.get_mut(i), hi.get_mut(i), p.get(i)) {
                *l = l.min(v);
                *h = h.max(v);
            }
        }
    }
    Some([lo, hi])
}

fn bounds_match(actual: &[[f64; 3]; 2], expected: &[[f64; 3]; 2], tol: f64) -> bool {
    let base_tol = if tol.is_finite() && tol > 0.0 {
        tol.max(1e-7)
    } else {
        1e-7
    };
    let near = |a: f64, b: f64| (a - b).abs() <= base_tol.max(b.abs() * 1e-7);
    (0..3).all(|i| {
        match (
            actual[0].get(i),
            actual[1].get(i),
            expected[0].get(i),
            expected[1].get(i),
        ) {
            (Some(&a0), Some(&a1), Some(&e0), Some(&e1)) => near(a0, e0) && near(a1, e1),
            _ => false,
        }
    })
}

fn arc_circumcircle(pts: &[[f64; 3]; 3]) -> Option<([f64; 3], f64)> {
    let a = sub(pts[1], pts[0]);
    let b = sub(pts[2], pts[0]);
    let n = cross(a, b);
    let nn = dot(n, n);
    if !nn.is_finite() || nn <= 1e-18 {
        return None;
    }
    let aa = dot(a, a);
    let bb = dot(b, b);
    let bn = cross(b, n);
    let na = cross(n, a);
    let inv = 0.5 / nn;
    let center = [
        pts[0][0] + (aa * bn[0] + bb * na[0]) * inv,
        pts[0][1] + (aa * bn[1] + bb * na[1]) * inv,
        pts[0][2] + (aa * bn[2] + bb * na[2]) * inv,
    ];
    let r = dist_sq(pts[0], center).sqrt();
    (r.is_finite() && r > 0.0).then_some((center, r))
}

/// Verify that a host publication receipt for an `Action::Command` step proves
/// non-interactive execution, exact representation (never faceted/mesh-only),
/// and bounds consistent with the requested points and options.
pub fn verify_command_receipt(
    name: &str,
    options: &BTreeMap<String, Value>,
    points: &[[f64; 3]],
    fact: &Value,
    tol: f64,
) -> Result<(), &'static str> {
    let spec = lookup(name).ok_or("command_not_allowlisted")?;
    if fact.get("prompt_requested").and_then(Value::as_bool) == Some(true)
        || fact.get("interactive_prompt").and_then(Value::as_bool) == Some(true)
    {
        return Err("unexpected_command_prompt");
    }
    if fact.get("valid").and_then(Value::as_bool) != Some(true) {
        return Err("modeling_receipt_invalid");
    }
    let bounds: [[f64; 3]; 2] = serde_json::from_value(
        fact.get("bounds")
            .cloned()
            .ok_or("modeling_receipt_invalid")?,
    )
    .map_err(|_| "modeling_receipt_invalid")?;
    if !bounds.iter().all(finite_bounded_point) || (0..3).any(|i| bounds[0][i] > bounds[1][i]) {
        return Err("modeling_receipt_invalid");
    }
    if fact.get("faceted").and_then(Value::as_bool) == Some(true)
        || fact.get("mesh_only").and_then(Value::as_bool) == Some(true)
        || fact.get("exact").and_then(Value::as_bool) == Some(false)
    {
        return Err("command_exact_representation_required");
    }
    let geom_type = fact.get("type").and_then(Value::as_str).unwrap_or("");
    if geom_type.is_empty()
        || geom_type.to_ascii_lowercase().contains("mesh")
        || geom_type == "PointCloud"
    {
        return Err("command_exact_representation_required");
    }

    match spec.expected_geometry {
        ExpectedGeometryKind::ExactCurve => {
            if geom_type != "NurbsCurve" {
                return Err("command_exact_representation_required");
            }
            match spec.name {
                "Line" => {
                    if fact.get("degree").and_then(Value::as_u64) != Some(1)
                        || fact.get("closed").and_then(Value::as_bool) != Some(false)
                    {
                        return Err("modeling_curve_unverified");
                    }
                    let (Some(&p0), Some(&p1)) = (points.first(), points.get(1)) else {
                        return Err("missing_command_point");
                    };
                    let start = if bool_option(options, "both_sides", false) {
                        [
                            2.0 * p0[0] - p1[0],
                            2.0 * p0[1] - p1[1],
                            2.0 * p0[2] - p1[2],
                        ]
                    } else {
                        p0
                    };
                    let expected = aabb_of(&[start, p1]).ok_or("missing_command_point")?;
                    if !bounds_match(&bounds, &expected, tol) {
                        return Err("modeling_dimensions_unverified");
                    }
                }
                "Circle" => {
                    if fact.get("closed").and_then(Value::as_bool) != Some(true)
                        || fact.get("planar").and_then(Value::as_bool) != Some(true)
                    {
                        return Err("modeling_curve_unverified");
                    }
                    let Some(&c) = points.first() else {
                        return Err("missing_command_point");
                    };
                    let r = options
                        .get("radius")
                        .and_then(Value::as_f64)
                        .ok_or("missing_command_option")?;
                    let plane = if bool_option(options, "vertical", false) {
                        "world_xz"
                    } else {
                        str_option(options, "plane", "world_xy")
                    };
                    let expected = match plane {
                        "world_xy" => [[c[0] - r, c[1] - r, c[2]], [c[0] + r, c[1] + r, c[2]]],
                        "world_xz" => [[c[0] - r, c[1], c[2] - r], [c[0] + r, c[1], c[2] + r]],
                        "world_yz" => [[c[0], c[1] - r, c[2] - r], [c[0], c[1] + r, c[2] + r]],
                        _ => return Err("invalid_command_option_value"),
                    };
                    if !bounds_match(&bounds, &expected, tol) {
                        return Err("modeling_dimensions_unverified");
                    }
                }
                "Polyline" => {
                    let expected_closed = bool_option(options, "closed", false);
                    if fact.get("degree").and_then(Value::as_u64) != Some(1)
                        || fact.get("closed").and_then(Value::as_bool) != Some(expected_closed)
                    {
                        return Err("modeling_curve_unverified");
                    }
                    let expected = aabb_of(points).ok_or("missing_command_point")?;
                    if !bounds_match(&bounds, &expected, tol) {
                        return Err("modeling_dimensions_unverified");
                    }
                }
                "Arc" => {
                    if fact.get("closed").and_then(Value::as_bool) != Some(false)
                        || fact.get("planar").and_then(Value::as_bool) != Some(true)
                    {
                        return Err("modeling_curve_unverified");
                    }
                    let arc_pts = resolve_arc_points(options, points, tol)?;
                    let (center, radius) =
                        arc_circumcircle(&arc_pts).ok_or("invalid_command_point")?;
                    let base_tol = if tol.is_finite() && tol > 0.0 {
                        tol.max(1e-7)
                    } else {
                        1e-7
                    };
                    for p in &arc_pts {
                        for i in 0..3 {
                            let eps = base_tol.max(p[i].abs() * 1e-7);
                            if bounds[0][i] > p[i] + eps || bounds[1][i] < p[i] - eps {
                                return Err("modeling_dimensions_unverified");
                            }
                        }
                    }
                    for i in 0..3 {
                        let lo = center[i] - radius;
                        let hi = center[i] + radius;
                        let eps_lo = base_tol.max(lo.abs() * 1e-7);
                        let eps_hi = base_tol.max(hi.abs() * 1e-7);
                        if bounds[0][i] < lo - eps_lo || bounds[1][i] > hi + eps_hi {
                            return Err("modeling_dimensions_unverified");
                        }
                    }
                }
                _ => return Err("command_not_allowlisted"),
            }
        }
        ExpectedGeometryKind::ExactPlanarSurface => {
            if geom_type != "Brep" || fact.get("solid").and_then(Value::as_bool) != Some(false) {
                return Err("command_exact_representation_required");
            }
            if let Some(face_types) = fact.get("face_types").and_then(Value::as_object)
                && (face_types.is_empty()
                    || face_types
                        .keys()
                        .any(|k| k.to_ascii_lowercase().contains("mesh")))
            {
                return Err("command_exact_representation_required");
            }
            let has_exact_proof = fact
                .get("recipe_kind")
                .and_then(Value::as_str)
                .is_some_and(|k| !k.is_empty())
                || fact
                    .get("surface_data")
                    .and_then(|s| s.get("available"))
                    .and_then(Value::as_bool)
                    == Some(true)
                || fact.get("planar").and_then(Value::as_bool) == Some(true);
            if !has_exact_proof {
                return Err("command_exact_representation_required");
            }
            let corners = resolve_plane_corners(options, points, tol)?;
            let expected = aabb_of(&corners).ok_or("missing_command_point")?;
            if !bounds_match(&bounds, &expected, tol) {
                return Err("modeling_dimensions_unverified");
            }
        }
    }
    Ok(())
}

/// JSON Schema properties map for the `command` `Action` variant inside `narwhal_model`.
pub fn action_schema_fields() -> Value {
    let point = json!({
        "type": "array",
        "items": {"type": "number", "minimum": -MAX_COORD, "maximum": MAX_COORD},
        "minItems": 3,
        "maxItems": 3
    });
    json!({
        "name": {
            "type": "string",
            "enum": allowlisted_command_names(),
            "description": "Exact canonical allowlisted registry command name. Unlisted commands are refused."
        },
        "options": {
            "type": "object",
            "description": "Strictly typed command options (bool/number/enum/string) per the allowlisted command specification; unknown options or wrong types are refused.",
            "additionalProperties": true
        },
        "points": {
            "type": "array",
            "items": point,
            "maxItems": MAX_COMMAND_POINTS,
            "description": "Finite 3D points [[x,y,z], ...] matching the allowlisted command's required point count."
        },
        "objects": {
            "type": "array",
            "items": {"type": "string", "format": "uuid"},
            "maxItems": MAX_COMMAND_OBJECTS,
            "uniqueItems": true,
            "description": "Explicit existing non-nil object UUIDs [uuid, ...] when required by the allowlisted command."
        }
    })
}

fn option_schema_json(opt: &OptionSpec) -> Value {
    let mut entry = Map::new();
    entry.insert("name".into(), json!(opt.name));
    entry.insert("required".into(), json!(opt.required));
    entry.insert("description".into(), json!(opt.description));
    match opt.kind {
        OptionType::Bool { default } => {
            entry.insert("type".into(), json!("bool"));
            entry.insert("default".into(), json!(default));
        }
        OptionType::Number {
            min,
            min_exclusive,
            max,
        } => {
            entry.insert("type".into(), json!("number"));
            if min_exclusive {
                entry.insert("exclusive_minimum".into(), json!(min));
            } else {
                entry.insert("minimum".into(), json!(min));
            }
            entry.insert("maximum".into(), json!(max));
        }
        OptionType::Enum { choices, default } => {
            entry.insert("type".into(), json!("enum"));
            entry.insert("choices".into(), json!(choices));
            entry.insert("default".into(), json!(default));
        }
        OptionType::String { min_len, max_len } => {
            entry.insert("type".into(), json!("string"));
            entry.insert("min_length".into(), json!(min_len));
            entry.insert("max_length".into(), json!(max_len));
        }
    }
    Value::Object(entry)
}

/// Structured allowlist entries exposed in `narwhal_capabilities`.
pub fn manifest_entries() -> Value {
    Value::Array(
        ALLOWLIST
            .iter()
            .map(|spec| {
                json!({
                    "name": spec.name,
                    "registry_key": spec.registry_key,
                    "registry_module": spec.registry_module,
                    "min_points": spec.min_points,
                    "max_points": spec.max_points,
                    "min_objects": spec.min_objects,
                    "max_objects": spec.max_objects,
                    "interactive_prompts_allowed": false,
                    "exact_representation_required": true,
                    "options": spec.options.iter().map(option_schema_json).collect::<Vec<_>>(),
                    "description": spec.description,
                })
            })
            .collect(),
    )
}
