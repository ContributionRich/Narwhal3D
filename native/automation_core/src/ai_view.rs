//! SPDX-License-Identifier: GPL-3.0-or-later
//! OURS: View-only camera, standard/named view, projection, and display-mode policy.
//!
//! Changes active viewport display state only; never mutates document geometry,
//! selection, or Undo history. Unknown named views and unknown or unimplemented
//! display modes are refused by name.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const TOOL_NAME: &str = "narwhal_view";
pub const MCP_TOOL_NAME: &str = "narwhal.view";
pub const MAX_NAMED_VIEW_BYTES: usize = 256;
pub const MAX_DISPLAY_MODE_BYTES: usize = 64;
pub const MAX_NAMED_VIEWS: usize = 256;

const ORTHO_DISTANCE: f64 = 31.494;
const PERSP_DISTANCE: f64 = 146.058;
const VIEW_TARGET: [f64; 3] = [0.0, 0.0, 0.0];
const VIEW_PERSP: [f64; 4] = [0.836518, 0.482962, 0.129406, 0.224139];
const FRAC_1_SQRT_2: f64 = std::f64::consts::FRAC_1_SQRT_2;
const NORM_EPS: f64 = 1e-9;

pub const IMPLEMENTED_DISPLAY_MODES: [&str; 4] = ["Wireframe", "Shaded", "Rendered", "Ghosted"];
const IMPLEMENTED_MODE_KEYS: [(&str, &str); 4] = [
    ("wireframe", "Wireframe"),
    ("shaded", "Shaded"),
    ("rendered", "Rendered"),
    ("ghosted", "Ghosted"),
];
const UNBUILT_MODE_KEYS: [(&str, &str); 7] = [
    ("xray", "X-Ray"),
    ("technical", "Technical"),
    ("artistic", "Artistic"),
    ("pen", "Pen"),
    ("arctic", "Arctic"),
    ("raytraced", "Raytraced"),
    ("monochrome", "Monochrome"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StandardView {
    Top,
    Bottom,
    Front,
    Back,
    Left,
    Right,
    Perspective,
}

impl StandardView {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Front => "front",
            Self::Back => "back",
            Self::Left => "left",
            Self::Right => "right",
            Self::Perspective => "perspective",
        }
    }

    pub const fn quaternion(self) -> [f64; 4] {
        match self {
            Self::Top => [1.0, 0.0, 0.0, 0.0],
            Self::Bottom => [0.0, 0.0, 1.0, 0.0],
            Self::Front => [FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0, 0.0],
            Self::Back => [0.0, 0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2],
            Self::Left => [0.5, 0.5, -0.5, -0.5],
            Self::Right => [0.5, 0.5, 0.5, 0.5],
            Self::Perspective => VIEW_PERSP,
        }
    }

    pub const fn projection(self) -> ProjectionMode {
        match self {
            Self::Perspective => ProjectionMode::Perspective,
            Self::Top | Self::Bottom | Self::Front | Self::Back | Self::Left | Self::Right => {
                ProjectionMode::Parallel
            }
        }
    }

    pub const fn default_distance(self) -> f64 {
        match self {
            Self::Perspective => PERSP_DISTANCE,
            Self::Top | Self::Bottom | Self::Front | Self::Back | Self::Left | Self::Right => {
                ORTHO_DISTANCE
            }
        }
    }

    pub const fn view_axis(self) -> Option<&'static str> {
        match self {
            Self::Top => Some("TOP"),
            Self::Front => Some("FRONT"),
            Self::Right => Some("RIGHT"),
            Self::Bottom | Self::Back | Self::Left | Self::Perspective => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionMode {
    Perspective,
    Parallel,
}

impl ProjectionMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Perspective => "perspective",
            Self::Parallel => "parallel",
        }
    }

    /// The projection code (`PERSP`/`ORTHO`) reported as `projection_code`.
    pub const fn projection_code(self) -> &'static str {
        match self {
            Self::Perspective => "PERSP",
            Self::Parallel => "ORTHO",
        }
    }

    /// Deprecated alias of [`Self::projection_code`]. The `blender_projection` output
    /// field is likewise kept, equal to `projection_code`, for one release (0.5.x).
    #[deprecated(note = "use projection_code")]
    pub const fn blender_projection(self) -> &'static str {
        self.projection_code()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewRequest {
    StandardView(StandardView),
    NamedView(String),
    Projection(ProjectionMode),
    DisplayMode(String),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NamedViewRow {
    pub name: String,
    pub projection: String,
    pub camera_location: [f64; 3],
    pub camera_direction: [f64; 3],
    pub camera_up: [f64; 3],
    #[serde(default)]
    pub target_point: Option<[f64; 3]>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewPlanInput {
    pub request: Map<String, Value>,
    #[serde(default)]
    pub named_views: Vec<NamedViewRow>,
    #[serde(default)]
    pub available_display_modes: Option<Vec<String>>,
}

/// JSON Schema for `narwhal_view` and `narwhal.view`.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "standard_view": {
                "type": "string",
                "enum": ["top", "bottom", "front", "back", "left", "right", "perspective"],
                "description": "Set the active viewport to a standard view orientation and its standard projection. Provide exactly one of standard_view, named_view, projection, or display_mode."
            },
            "named_view": {
                "type": "string",
                "minLength": 1,
                "maxLength": MAX_NAMED_VIEW_BYTES,
                "description": "Restore an existing named view from the active document by exact name. Unknown names are refused by name. Provide exactly one of standard_view, named_view, projection, or display_mode."
            },
            "projection": {
                "type": "string",
                "enum": ["perspective", "parallel"],
                "description": "Switch the active viewport projection between perspective and parallel (orthographic) without mutating geometry. Provide exactly one of standard_view, named_view, projection, or display_mode."
            },
            "display_mode": {
                "type": "string",
                "minLength": 1,
                "maxLength": MAX_DISPLAY_MODE_BYTES,
                "description": "Set the active viewport display mode (Wireframe, Shaded, Rendered, Ghosted). Unknown or unimplemented display modes are refused by name. Provide exactly one of standard_view, named_view, projection, or display_mode."
            }
        },
        "required": [],
        "additionalProperties": false
    })
}

fn valid_bounded_text(s: &str, max_bytes: usize) -> bool {
    !s.is_empty()
        && !s.trim().is_empty()
        && s.len() <= max_bytes
        && !s.chars().any(char::is_control)
}

/// Strictly parse and validate `narwhal_view` arguments, enforcing exactly one
/// of `standard_view`, `named_view`, `projection`, or `display_mode`.
pub fn parse_request(args: &Map<String, Value>) -> Result<ViewRequest, &'static str> {
    if args.len() != 1 {
        return Err("invalid_view_arguments");
    }
    let Some((key, value)) = args.iter().next() else {
        return Err("invalid_view_arguments");
    };
    let text = value.as_str().ok_or("invalid_view_arguments")?;
    match key.as_str() {
        "standard_view" => match text {
            "top" => Ok(ViewRequest::StandardView(StandardView::Top)),
            "bottom" => Ok(ViewRequest::StandardView(StandardView::Bottom)),
            "front" => Ok(ViewRequest::StandardView(StandardView::Front)),
            "back" => Ok(ViewRequest::StandardView(StandardView::Back)),
            "left" => Ok(ViewRequest::StandardView(StandardView::Left)),
            "right" => Ok(ViewRequest::StandardView(StandardView::Right)),
            "perspective" => Ok(ViewRequest::StandardView(StandardView::Perspective)),
            _ => Err("invalid_view_arguments"),
        },
        "projection" => match text {
            "perspective" => Ok(ViewRequest::Projection(ProjectionMode::Perspective)),
            "parallel" => Ok(ViewRequest::Projection(ProjectionMode::Parallel)),
            _ => Err("invalid_view_arguments"),
        },
        "named_view" => {
            if !valid_bounded_text(text, MAX_NAMED_VIEW_BYTES) {
                return Err("invalid_view_arguments");
            }
            Ok(ViewRequest::NamedView(text.to_owned()))
        }
        "display_mode" => {
            if !valid_bounded_text(text, MAX_DISPLAY_MODE_BYTES) {
                return Err("invalid_view_arguments");
            }
            Ok(ViewRequest::DisplayMode(text.to_owned()))
        }
        _ => Err("invalid_view_arguments"),
    }
}

pub fn validate_args(args: &Map<String, Value>) -> Result<(), &'static str> {
    parse_request(args).map(|_| ())
}

fn normalize_display_mode_key(text: &str) -> String {
    let trimmed = text.trim().trim_start_matches(['_', '-']);
    trimmed
        .chars()
        .filter(|&c| c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

fn display_mode_refusal(
    code: &'static str,
    requested: &str,
    canonical: Option<&str>,
    available: &[String],
    message: String,
) -> Value {
    let mut obj = json!({
        "applied": false,
        "is_error": true,
        "code": code,
        "display_mode": requested,
        "available_display_modes": available,
        "message": message,
        "scope": "active_viewport",
        "document_mutated": false,
        "view_mutated": false,
    });
    if let Some(name) = canonical
        && let Some(map) = obj.as_object_mut()
    {
        map.insert("recognized_display_mode".into(), json!(name));
    }
    obj
}

/// Validate a syntactically valid display-mode string against the canonical
/// implemented display-mode catalog (and optional host-observed mode list).
/// Unknown or unimplemented modes return a structured refusal naming the mode.
pub fn validate_display_mode_policy(
    requested: &str,
    available_host_modes: Option<&[String]>,
) -> Result<&'static str, Value> {
    let available: Vec<String> = match available_host_modes {
        Some(host) => IMPLEMENTED_DISPLAY_MODES
            .iter()
            .filter(|m| host.iter().any(|h| h.eq_ignore_ascii_case(m)))
            .map(|m| (*m).to_string())
            .collect(),
        None => IMPLEMENTED_DISPLAY_MODES
            .iter()
            .map(|m| (*m).to_string())
            .collect(),
    };
    let key = normalize_display_mode_key(requested);
    if key.is_empty() {
        return Err(display_mode_refusal(
            "unknown_display_mode",
            requested,
            None,
            &available,
            format!(
                "Unknown display mode '{requested}'. Available display modes: {}.",
                available.join(", ")
            ),
        ));
    }
    for &(mode_key, canonical) in &IMPLEMENTED_MODE_KEYS {
        if mode_key == key {
            if let Some(host) = available_host_modes
                && !host.iter().any(|h| h.eq_ignore_ascii_case(canonical))
            {
                return Err(display_mode_refusal(
                    "unknown_display_mode",
                    requested,
                    Some(canonical),
                    &available,
                    format!(
                        "Display mode '{requested}' is unavailable in this session. Available display modes: {}.",
                        available.join(", ")
                    ),
                ));
            }
            return Ok(canonical);
        }
    }
    for &(mode_key, canonical) in &UNBUILT_MODE_KEYS {
        if mode_key == key {
            return Err(display_mode_refusal(
                "display_mode_not_implemented",
                requested,
                Some(canonical),
                &available,
                format!("Display mode '{canonical}' is not implemented yet."),
            ));
        }
    }
    Err(display_mode_refusal(
        "unknown_display_mode",
        requested,
        None,
        &available,
        format!(
            "Unknown display mode '{requested}'. Available display modes: {}.",
            available.join(", ")
        ),
    ))
}

fn finite3(v: [f64; 3]) -> bool {
    let [x, y, z] = v;
    x.is_finite() && y.is_finite() && z.is_finite()
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    ax * bx + ay * by + az * bz
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx]
}

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    if !finite3(v) {
        return None;
    }
    let len = dot(v, v).sqrt();
    if !len.is_finite() || len < NORM_EPS {
        return None;
    }
    let [x, y, z] = v;
    Some([x / len, y / len, z / len])
}

/// Convert orthonormal view-space basis `[right, up, back]` into a canonical
/// unit quaternion `[w, x, y, z]` using Shepperd's 4-branch method.
fn basis_to_quaternion(right: [f64; 3], up: [f64; 3], back: [f64; 3]) -> Option<[f64; 4]> {
    let [r00, r10, r20] = right;
    let [r01, r11, r21] = up;
    let [r02, r12, r22] = back;
    let trace = r00 + r11 + r22;
    let (mut w, mut qx, mut qy, mut qz) = if trace > 0.0 {
        let s = 2.0 * (trace + 1.0).sqrt();
        (0.25 * s, (r21 - r12) / s, (r02 - r20) / s, (r10 - r01) / s)
    } else if r00 >= r11 && r00 >= r22 {
        let s = 2.0 * (1.0 + r00 - r11 - r22).sqrt();
        ((r21 - r12) / s, 0.25 * s, (r01 + r10) / s, (r02 + r20) / s)
    } else if r11 >= r22 {
        let s = 2.0 * (1.0 + r11 - r00 - r22).sqrt();
        ((r02 - r20) / s, (r01 + r10) / s, 0.25 * s, (r12 + r21) / s)
    } else {
        let s = 2.0 * (1.0 + r22 - r00 - r11).sqrt();
        ((r10 - r01) / s, (r02 + r20) / s, (r12 + r21) / s, 0.25 * s)
    };
    let norm = (w * w + qx * qx + qy * qy + qz * qz).sqrt();
    if !norm.is_finite() || norm < NORM_EPS {
        return None;
    }
    w /= norm;
    qx /= norm;
    qy /= norm;
    qz /= norm;
    let flip = if w.abs() > 1e-12 {
        w < 0.0
    } else if qx.abs() > 1e-12 {
        qx < 0.0
    } else if qy.abs() > 1e-12 {
        qy < 0.0
    } else {
        qz < 0.0
    };
    if flip {
        Some([-w, -qx, -qy, -qz])
    } else {
        Some([w, qx, qy, qz])
    }
}

fn parse_named_view_projection(raw: &str) -> Option<ProjectionMode> {
    match raw {
        "perspective" | "PERSP" => Some(ProjectionMode::Perspective),
        "parallel" | "ORTHO" => Some(ProjectionMode::Parallel),
        _ => None,
    }
}

fn plan_named_view(name: &str, rows: &[NamedViewRow]) -> Value {
    let available: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
    let Some(row) = rows.iter().find(|r| r.name == name) else {
        return json!({
            "applied": false,
            "is_error": true,
            "code": "unknown_named_view",
            "named_view": name,
            "available_named_views": available,
            "message": format!("Unknown named view '{name}'."),
            "scope": "active_viewport",
            "document_mutated": false,
            "view_mutated": false,
        });
    };
    let Some(proj) = parse_named_view_projection(&row.projection) else {
        return json!({
            "applied": false,
            "is_error": true,
            "code": "invalid_named_view_camera",
            "named_view": name,
            "message": format!("Named view '{name}' has an unsupported projection."),
            "scope": "active_viewport",
            "document_mutated": false,
            "view_mutated": false,
        });
    };
    if !finite3(row.camera_location) {
        return json!({
            "applied": false,
            "is_error": true,
            "code": "invalid_named_view_camera",
            "named_view": name,
            "message": format!("Named view '{name}' has a non-finite camera location."),
            "scope": "active_viewport",
            "document_mutated": false,
            "view_mutated": false,
        });
    }
    let Some(dir_hat) = normalize(row.camera_direction) else {
        return json!({
            "applied": false,
            "is_error": true,
            "code": "invalid_named_view_camera",
            "named_view": name,
            "message": format!("Named view '{name}' has a degenerate camera direction."),
            "scope": "active_viewport",
            "document_mutated": false,
            "view_mutated": false,
        });
    };
    let Some(up_raw) = normalize(row.camera_up) else {
        return json!({
            "applied": false,
            "is_error": true,
            "code": "invalid_named_view_camera",
            "named_view": name,
            "message": format!("Named view '{name}' has a degenerate camera up vector."),
            "scope": "active_viewport",
            "document_mutated": false,
            "view_mutated": false,
        });
    };
    let [dx, dy, dz] = dir_hat;
    let back = [-dx, -dy, -dz];
    let Some(right) = normalize(cross(up_raw, back)) else {
        return json!({
            "applied": false,
            "is_error": true,
            "code": "invalid_named_view_camera",
            "named_view": name,
            "message": format!("Named view '{name}' has collinear camera direction and up vectors."),
            "scope": "active_viewport",
            "document_mutated": false,
            "view_mutated": false,
        });
    };
    let Some(up) = normalize(cross(back, right)) else {
        return json!({
            "applied": false,
            "is_error": true,
            "code": "invalid_named_view_camera",
            "named_view": name,
            "message": format!("Named view '{name}' has a degenerate camera basis."),
            "scope": "active_viewport",
            "document_mutated": false,
            "view_mutated": false,
        });
    };
    let Some(quat) = basis_to_quaternion(right, up, back) else {
        return json!({
            "applied": false,
            "is_error": true,
            "code": "invalid_named_view_camera",
            "named_view": name,
            "message": format!("Named view '{name}' failed orientation conversion."),
            "scope": "active_viewport",
            "document_mutated": false,
            "view_mutated": false,
        });
    };
    let default_dist = match proj {
        ProjectionMode::Perspective => PERSP_DISTANCE,
        ProjectionMode::Parallel => ORTHO_DISTANCE,
    };
    let [lx, ly, lz] = row.camera_location;
    let (target, distance) = match row.target_point {
        Some(t) if finite3(t) => {
            let [tx, ty, tz] = t;
            let forward_dist = dot([tx - lx, ty - ly, tz - lz], dir_hat);
            if forward_dist.is_finite() && forward_dist > 1e-6 {
                (t, forward_dist)
            } else {
                (t, default_dist)
            }
        }
        Some(_) => {
            return json!({
                "applied": false,
                "is_error": true,
                "code": "invalid_named_view_camera",
                "named_view": name,
                "message": format!("Named view '{name}' has a non-finite target point."),
                "scope": "active_viewport",
                "document_mutated": false,
                "view_mutated": false,
            });
        }
        None => (
            [
                lx + dx * default_dist,
                ly + dy * default_dist,
                lz + dz * default_dist,
            ],
            default_dist,
        ),
    };
    json!({
        "applied": true,
        "is_error": false,
        "kind": "named_view",
        "named_view": row.name,
        "projection": proj.as_str(),
        "projection_code": proj.projection_code(),
        // Deprecated alias of projection_code, kept for one release.
        "blender_projection": proj.projection_code(),
        "rotation_quaternion": quat,
        "target": target,
        "distance": distance,
        "scope": "active_viewport",
        "document_mutated": false,
        "view_mutated": true,
    })
}

/// Resolve a validated `narwhal_view` request against host-supplied named views
/// and display modes, producing either an executable viewport plan or a
/// structured refusal naming the unknown/unimplemented view or mode.
pub fn plan_view(input: ViewPlanInput) -> Result<Value, &'static str> {
    let req = parse_request(&input.request)?;
    if input.named_views.len() > MAX_NAMED_VIEWS {
        return Err("named_views_limit_exceeded");
    }
    Ok(match req {
        ViewRequest::StandardView(view) => {
            let proj = view.projection();
            json!({
                "applied": true,
                "is_error": false,
                "kind": "standard_view",
                "standard_view": view.as_str(),
                "projection": proj.as_str(),
                "projection_code": proj.projection_code(),
                // Deprecated alias of projection_code, kept for one release.
                "blender_projection": proj.projection_code(),
                "rotation_quaternion": view.quaternion(),
                "target": VIEW_TARGET,
                "distance": view.default_distance(),
                "view_axis": view.view_axis(),
                "scope": "active_viewport",
                "document_mutated": false,
                "view_mutated": true,
            })
        }
        ViewRequest::NamedView(name) => plan_named_view(&name, &input.named_views),
        ViewRequest::Projection(proj) => {
            json!({
                "applied": true,
                "is_error": false,
                "kind": "projection",
                "projection": proj.as_str(),
                "projection_code": proj.projection_code(),
                // Deprecated alias of projection_code, kept for one release.
                "blender_projection": proj.projection_code(),
                "scope": "active_viewport",
                "document_mutated": false,
                "view_mutated": true,
            })
        }
        ViewRequest::DisplayMode(mode) => {
            match validate_display_mode_policy(&mode, input.available_display_modes.as_deref()) {
                Ok(canonical) => json!({
                    "applied": true,
                    "is_error": false,
                    "kind": "display_mode",
                    "display_mode": canonical,
                    "scope": "active_viewport",
                    "document_mutated": false,
                    "view_mutated": true,
                }),
                Err(refusal) => refusal,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_enforces_exact_one_of_four_fields() {
        let mut s = schema();
        assert_eq!(s["additionalProperties"], json!(false));
        assert_eq!(s["required"], json!([]));

        for valid in [
            json!({"standard_view": "top"}),
            json!({"standard_view": "bottom"}),
            json!({"standard_view": "front"}),
            json!({"standard_view": "back"}),
            json!({"standard_view": "left"}),
            json!({"standard_view": "right"}),
            json!({"standard_view": "perspective"}),
            json!({"named_view": "Iso Detail"}),
            json!({"projection": "perspective"}),
            json!({"projection": "parallel"}),
            json!({"display_mode": "Shaded"}),
        ] {
            let map: Map<String, Value> = serde_json::from_value(valid).unwrap();
            assert!(validate_args(&map).is_ok(), "{map:?}");
        }

        for invalid in [
            json!({}),
            json!({"standard_view": "top", "projection": "parallel"}),
            json!({"standard_view": "top", "named_view": null}),
            json!({"standard_view": "top", "extra": true}),
            json!({"extra": "top"}),
            json!({"standard_view": "isometric"}),
            json!({"standard_view": "Top"}),
            json!({"standard_view": null}),
            json!({"projection": "ortho"}),
            json!({"projection": "PERSP"}),
            json!({"named_view": ""}),
            json!({"named_view": "   "}),
            json!({"named_view": "bad\nname"}),
            json!({"named_view": "a".repeat(MAX_NAMED_VIEW_BYTES + 1)}),
            json!({"display_mode": ""}),
            json!({"display_mode": "   "}),
            json!({"display_mode": "bad\tmode"}),
            json!({"display_mode": "m".repeat(MAX_DISPLAY_MODE_BYTES + 1)}),
        ] {
            let map: Map<String, Value> = serde_json::from_value(invalid).unwrap();
            assert_eq!(
                validate_args(&map),
                Err("invalid_view_arguments"),
                "{map:?}"
            );
        }
        // Keep compiler happy on mutable binding only if needed.
        s["type"] = json!("object");
    }

    #[test]
    fn standard_views_produce_expected_orthonormal_quaternions_and_projections() {
        for (name, want_proj, want_blender, want_quat) in [
            ("top", "parallel", "ORTHO", [1.0, 0.0, 0.0, 0.0]),
            ("bottom", "parallel", "ORTHO", [0.0, 0.0, 1.0, 0.0]),
            (
                "front",
                "parallel",
                "ORTHO",
                [FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0, 0.0],
            ),
            (
                "back",
                "parallel",
                "ORTHO",
                [0.0, 0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2],
            ),
            ("left", "parallel", "ORTHO", [0.5, 0.5, -0.5, -0.5]),
            ("right", "parallel", "ORTHO", [0.5, 0.5, 0.5, 0.5]),
            ("perspective", "perspective", "PERSP", VIEW_PERSP),
        ] {
            let req: Map<String, Value> =
                serde_json::from_value(json!({"standard_view": name})).unwrap();
            let out = plan_view(ViewPlanInput {
                request: req,
                named_views: vec![],
                available_display_modes: None,
            })
            .unwrap();
            assert_eq!(out["applied"], json!(true));
            assert_eq!(out["is_error"], json!(false));
            assert_eq!(out["document_mutated"], json!(false));
            assert_eq!(out["view_mutated"], json!(true));
            assert_eq!(out["projection"], json!(want_proj));
            assert_eq!(out["blender_projection"], json!(want_blender));
            assert_eq!(out["projection_code"], json!(want_blender));
            let got_quat: [f64; 4] =
                serde_json::from_value(out["rotation_quaternion"].clone()).unwrap();
            for (g, w) in got_quat.iter().zip(want_quat.iter()) {
                assert!(
                    (g - w).abs() < 1e-12,
                    "{name}: {got_quat:?} vs {want_quat:?}"
                );
            }
        }
    }

    #[test]
    fn named_view_and_display_mode_refusals_name_offending_inputs() {
        let out_missing_view = plan_view(ViewPlanInput {
            request: serde_json::from_value(json!({"named_view": "MissingIso"})).unwrap(),
            named_views: vec![NamedViewRow {
                name: "SavedTop".into(),
                projection: "parallel".into(),
                camera_location: [0.0, 0.0, 50.0],
                camera_direction: [0.0, 0.0, -1.0],
                camera_up: [0.0, 1.0, 0.0],
                target_point: Some([0.0, 0.0, 0.0]),
            }],
            available_display_modes: None,
        })
        .unwrap();
        assert_eq!(out_missing_view["applied"], json!(false));
        assert_eq!(out_missing_view["is_error"], json!(true));
        assert_eq!(out_missing_view["code"], json!("unknown_named_view"));
        assert_eq!(out_missing_view["named_view"], json!("MissingIso"));
        assert!(
            out_missing_view["message"]
                .as_str()
                .unwrap()
                .contains("MissingIso")
        );

        let out_unknown_mode = plan_view(ViewPlanInput {
            request: serde_json::from_value(json!({"display_mode": "NeonCustom"})).unwrap(),
            named_views: vec![],
            available_display_modes: None,
        })
        .unwrap();
        assert_eq!(out_unknown_mode["applied"], json!(false));
        assert_eq!(out_unknown_mode["is_error"], json!(true));
        assert_eq!(out_unknown_mode["code"], json!("unknown_display_mode"));
        assert_eq!(out_unknown_mode["display_mode"], json!("NeonCustom"));
        assert!(
            out_unknown_mode["message"]
                .as_str()
                .unwrap()
                .contains("NeonCustom")
        );

        let out_unbuilt = plan_view(ViewPlanInput {
            request: serde_json::from_value(json!({"display_mode": "X-Ray"})).unwrap(),
            named_views: vec![],
            available_display_modes: None,
        })
        .unwrap();
        assert_eq!(out_unbuilt["applied"], json!(false));
        assert_eq!(out_unbuilt["is_error"], json!(true));
        assert_eq!(out_unbuilt["code"], json!("display_mode_not_implemented"));
        assert!(out_unbuilt["message"].as_str().unwrap().contains("X-Ray"));

        let out_ok_mode = plan_view(ViewPlanInput {
            request: serde_json::from_value(json!({"display_mode": "ghosted"})).unwrap(),
            named_views: vec![],
            available_display_modes: None,
        })
        .unwrap();
        assert_eq!(out_ok_mode["applied"], json!(true));
        assert_eq!(out_ok_mode["display_mode"], json!("Ghosted"));
    }
}
