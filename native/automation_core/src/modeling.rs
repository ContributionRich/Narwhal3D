//! Generalized exact-CAD batches. No kernel, filesystem, provider or host calls.
//! Authority enters only through trusted-host mode/decision calls, never model text.
pub use crate::bevel_edges::{BevelEdgeRef, MAX_BEVEL_EDGES};
use crate::{
    bevel_edges::{reject_null_bevel_edges, validate_bevel_step, verify_bevel_receipt},
    catalog,
    conversation::Token,
    provider::ToolResult,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};

/// OURS: deterministic camera basis, looking toward the target from a relative
/// direction. Only display orientation changes; no document geometry is touched.
pub fn view_basis(direction: [f64; 3]) -> Result<Value, &'static str> {
    if direction.iter().any(|v| !v.is_finite() || v.abs() > 1e6) {
        return Err("invalid_view_direction");
    }
    let norm = direction.iter().map(|v| v * v).sum::<f64>().sqrt();
    if norm < 1e-9 {
        return Err("invalid_view_direction");
    }
    let back = direction.map(|v| v / norm);
    let up = if back[2].abs() > 0.99 {
        [0., 1., 0.]
    } else {
        [0., 0., 1.]
    };
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let right = cross(up, back);
    let length = right.iter().map(|v| v * v).sum::<f64>().sqrt();
    let right = right.map(|v| v / length);
    let up = cross(back, right);
    Ok(json!({"rotation_rows":[[right[0],up[0],back[0]],
        [right[1],up[1],back[1]],[right[2],up[2],back[2]]]}))
}

/// Conservative perspective fit for a bounding sphere. Projection diagonal comes
/// from the actual host viewport, so narrow panes and lens changes remain safe.
/// This is display coordination only; no geometry is approximated or changed.
pub fn framing(bounds: Vec<[[f64; 3]; 2]>, projection: [f64; 2]) -> Result<Value, &'static str> {
    if bounds.is_empty()
        || bounds.len() > MAX_STEPS
        || projection
            .iter()
            .any(|s| !s.is_finite() || *s <= 0.0 || *s > 1e6)
    {
        return Err("invalid_framing_input");
    }
    let mut low = [f64::INFINITY; 3];
    let mut high = [f64::NEG_INFINITY; 3];
    for b in bounds {
        for i in 0..3 {
            if !b[0][i].is_finite()
                || !b[1][i].is_finite()
                || b[0][i] > b[1][i]
                || b.iter().any(|p| p[i].abs() > 1e9)
            {
                return Err("invalid_framing_input");
            }
            low[i] = low[i].min(b[0][i]);
            high[i] = high[i].max(b[1][i]);
        }
    }
    let center: [f64; 3] = std::array::from_fn(|i| (low[i] + high[i]) / 2.0);
    let radius = (0..3)
        .map(|i| ((high[i] - low[i]) / 2.0).powi(2))
        .sum::<f64>()
        .sqrt()
        .max(0.001);
    let scale = projection[0].max(projection[1]);
    let distance = radius * (1.0 + scale * scale).sqrt() * 1.15;
    Ok(json!({"center":center,"distance":distance}))
}

pub const MAX_STEPS: usize = 48;
/// Longest block definition name an `insert_block` action may name.
pub const MAX_BLOCK_NAME: usize = 256;
/// Most objects one `create_block` action takes.
pub const MAX_BLOCK_SOURCES: usize = 64;

/// Row-major 4x4: scale about `center`, rotate by `degrees` about `axis` through `center`,
/// then translate by `t` (the `transform` action; `insert_block` uses a zero center).
pub fn transform_matrix(
    t: [f64; 3],
    s: [f64; 3],
    c: [f64; 3],
    degrees: f64,
    axis: [f64; 3],
) -> [f64; 16] {
    let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    let (x, y, z) = if len > 0.0 {
        (axis[0] / len, axis[1] / len, axis[2] / len)
    } else {
        (0.0, 0.0, 1.0)
    };
    let (sn, cs) = degrees.to_radians().sin_cos();
    let v = 1.0 - cs;
    let r = [
        [cs + x * x * v, x * y * v - z * sn, x * z * v + y * sn],
        [y * x * v + z * sn, cs + y * y * v, y * z * v - x * sn],
        [z * x * v - y * sn, z * y * v + x * sn, cs + z * z * v],
    ];
    // M = T * R' * S' where S' scales about c and R' rotates about c:
    // p -> c + R (diag(s) (p - c)) + t
    let mut m = [0.0; 16];
    for i in 0..3 {
        let mut off = c[i] + t[i];
        for j in 0..3 {
            m[i * 4 + j] = r[i][j] * s[j];
            off -= r[i][j] * s[j] * c[j];
        }
        m[i * 4 + 3] = off;
    }
    m[15] = 1.0;
    m
}

/// The receipt of `insert_block` / `create_block` against the approved action: the names,
/// the members and the placement the document holds.
fn check_block_receipt(step: &Step, output: &Value) -> Result<(), &'static str> {
    const BAD: &str = "modeling_block_unverified";
    if output["applied"] != true || output["objects"] != json!([]) {
        return Err("modeling_receipt_invalid");
    }
    let block = &output["block"];
    let id_ok = |key: &str| block[key].as_str().is_some_and(canonical_non_nil_uuid);
    let actual: [[f64; 4]; 4] =
        serde_json::from_value(block["transform"].clone()).map_err(|_| BAD)?;
    let expected = match &step.action {
        Action::InsertBlock {
            definition,
            point,
            rotation_degrees,
            axis,
            scale,
        } => {
            if block["definition_name"] != *definition || !id_ok("object_id") {
                return Err(BAD);
            }
            transform_matrix(*point, *scale, [0.0; 3], *rotation_degrees, *axis)
        }
        Action::CreateBlock {
            name,
            object_ids,
            base_point,
        } => {
            let members: Vec<String> = object_ids.iter().map(|s| s.to_ascii_lowercase()).collect();
            if block["name"] != *name
                || block["member_ids"] != json!(members)
                || block["member_count"] != json!(members.len())
                || block["base_point"] != json!(base_point)
                || !id_ok("instance_id")
            {
                return Err(BAD);
            }
            transform_matrix(*base_point, [1.0; 3], [0.0; 3], 0.0, [0.0, 0.0, 1.0])
        }
        _ => return Err(BAD),
    };
    let close = actual
        .iter()
        .flatten()
        .zip(expected)
        .all(|(a, e)| (a - e).abs() <= 1e-12 * e.abs().max(1.0));
    if block["step"] != step.id || !id_ok("definition_id") || !close {
        return Err(BAD);
    }
    Ok(())
}
pub const MAX_GROUP_MEMBERS: usize = 64;
pub const GROUP_IDENTITY_SCOPE: &str = "stable_uuid_not_name_or_index";
const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";
const MAX_BATCH_BYTES: usize = 48_000;
pub const MAX_RECEIPT_BYTES: usize = 48_000;

pub(crate) fn check_receipt_budget(output: &Value) -> Result<(), &'static str> {
    if serde_json::to_vec(output)
        .map_err(|_| "modeling_receipt_invalid")?
        .len()
        > MAX_RECEIPT_BYTES
    {
        return Err("modeling_receipt_budget");
    }
    Ok(())
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Review,
    Build,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub label: String,
    pub steps: Vec<Step>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    pub name: String,
    /// Unpublished intermediate geometry can be referenced by later steps.
    pub publish: bool,
    /// Explicit stable UUID replacement; never name-based targeting or deletion.
    pub replace: Option<String>,
    pub action: Action,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Undo {},
    /// Undo or Redo to a `narwhal.history` step, over this session's own records only.
    UndoTo {
        step_id: u64,
    },
    Point {
        point: [f64; 3],
    },
    Circle {
        center: [f64; 3],
        radius: f64,
    },
    Curve {
        points: Vec<[f64; 3]>,
        closed: bool,
    },
    Nurbs {
        degree: usize,
        points: Vec<[f64; 4]>,
        knots: Vec<f64>,
        closed: bool,
    },
    NurbsSurface {
        degree_u: usize,
        degree_v: usize,
        points: Vec<Vec<[f64; 4]>>,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
    },
    Box {
        origin: [f64; 3],
        size: [f64; 3],
    },
    Sphere {
        center: [f64; 3],
        radius: f64,
    },
    Cylinder {
        center: [f64; 3],
        radius: f64,
        height: f64,
    },
    Cone {
        center: [f64; 3],
        radius: f64,
        height: f64,
    },
    Transform {
        source: String,
        translation: [f64; 3],
        scale: [f64; 3],
        center: [f64; 3],
        rotation_degrees: f64,
        axis: [f64; 3],
    },
    Mirror {
        source: String,
        origin: [f64; 3],
        normal: [f64; 3],
    },
    Array {
        source: String,
        kind: crate::mirror_array::ArrayKind,
        count: u32,
        #[serde(default)]
        offset: Option<[f64; 3]>,
        #[serde(default)]
        axis_origin: Option<[f64; 3]>,
        #[serde(default)]
        axis_direction: Option<[f64; 3]>,
        #[serde(default)]
        angle_degrees: Option<f64>,
    },
    Revolve {
        source: String,
        axis_start: [f64; 3],
        axis_end: [f64; 3],
        start_degrees: f64,
        end_degrees: f64,
        solid: bool,
    },
    Pipe {
        source: String,
        radius: f64,
        cap: bool,
    },
    Extrude {
        source: String,
        distance: f64,
        direction: [f64; 3],
        solid: bool,
    },
    Boolean {
        left: String,
        right: String,
        kind: BooleanKind,
    },
    Loft {
        sections: Vec<String>,
    },
    Join {
        sources: Vec<String>,
    },
    Cap {
        source: String,
    },
    Bevel {
        source: String,
        size: f64,
        chamfer: bool,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "reject_null_bevel_edges"
        )]
        edges: Option<Vec<BevelEdgeRef>>,
    },
    Thickness {
        source: String,
        distance: f64,
    },
    Outline {
        source: String,
    },
    OffsetCurve {
        source: String,
        distance: f64,
        plane_normal: [f64; 3],
    },
    SplitCurve {
        source: String,
        parameters: Vec<f64>,
    },
    TrimCurve {
        source: String,
        cutter: String,
        keep_point: [f64; 3],
    },
    Attributes {
        source: String,
        name: Option<String>,
        layer_id: Option<String>,
        color: Option<[u8; 3]>,
        visible: Option<bool>,
        /// Key to value; a null value removes the key.
        #[serde(default)]
        user_text: Option<BTreeMap<String, Option<String>>>,
    },
    CreateLayer {
        name: String,
        #[serde(deserialize_with = "crate::workspace::explicit_parent")]
        parent_id: Option<String>,
        color: Option<[u8; 3]>,
    },
    UpdateLayer {
        layer_id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        color: Option<[u8; 3]>,
        #[serde(default)]
        visible: Option<bool>,
        #[serde(default)]
        locked: Option<bool>,
        #[serde(default)]
        make_current: Option<bool>,
    },
    CreateGroup {
        object_ids: Vec<String>,
        name: Option<String>,
    },
    Command {
        name: String,
        options: BTreeMap<String, Value>,
        points: Vec<[f64; 3]>,
        objects: Vec<String>,
    },
    UpdateGroup {
        group_id: String,
        add: Vec<String>,
        remove: Vec<String>,
    },
    Ungroup {
        group_id: String,
    },
    /// Place a new instance of an existing block definition (#1260).
    InsertBlock {
        definition: String,
        point: [f64; 3],
        rotation_degrees: f64,
        axis: [f64; 3],
        scale: [f64; 3],
    },
    /// Make a block definition of existing objects; one instance takes their place (#1260).
    CreateBlock {
        name: String,
        object_ids: Vec<String>,
        base_point: [f64; 3],
    },
    DocumentSettings {
        #[serde(default)]
        unit_system: Option<String>,
        #[serde(default)]
        scale_geometry: Option<bool>,
        #[serde(default)]
        absolute_tolerance: Option<f64>,
        #[serde(default)]
        angle_tolerance_degrees: Option<f64>,
        #[serde(default)]
        relative_tolerance: Option<f64>,
    },
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum BooleanKind {
    Union,
    Difference,
    Intersection,
}
fn bounded(v: f64) -> bool {
    v.is_finite() && v.abs() <= 1e6
}
fn positive(v: f64, tol: f64) -> bool {
    bounded(v) && v > tol.max(1e-9)
}
fn vector(v: &[f64; 3]) -> bool {
    v.iter().all(|x| bounded(*x))
}
fn direction(v: &[f64; 3]) -> bool {
    vector(v) && v.iter().map(|x| x * x).sum::<f64>() > 1e-18
}
fn non_nil_uuid(id: &str) -> bool {
    catalog::uuid(id) && !id.eq_ignore_ascii_case(NIL_UUID)
}
fn canonical_non_nil_uuid(id: &str) -> bool {
    non_nil_uuid(id) && id.bytes().all(|b| !b.is_ascii_uppercase())
}
fn valid_group_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.len() <= 96
        && !name.chars().any(char::is_control)
}
fn valid_existing_group_name(name: &str) -> bool {
    name.len() <= 256 && !name.chars().any(char::is_control)
}
fn unique_disjoint_uuids(add: &[String], remove: &[String]) -> bool {
    let mut seen_add = HashSet::with_capacity(add.len());
    for id in add {
        if !seen_add.insert(id.to_ascii_lowercase()) {
            return false;
        }
    }
    let mut seen_remove = HashSet::with_capacity(remove.len());
    for id in remove {
        let lower = id.to_ascii_lowercase();
        if seen_add.contains(&lower) || !seen_remove.insert(lower) {
            return false;
        }
    }
    true
}
fn collect_canonical_uuids(
    values: &[Value],
) -> Result<(Vec<String>, HashSet<String>), &'static str> {
    let mut out = Vec::with_capacity(values.len());
    let mut seen = HashSet::with_capacity(values.len());
    for item in values {
        let id = item.as_str().ok_or("modeling_group_unverified")?;
        if !canonical_non_nil_uuid(id) || !seen.insert(id.to_string()) {
            return Err("modeling_group_unverified");
        }
        out.push(id.to_string());
    }
    Ok((out, seen))
}
impl Step {
    pub fn is_published_geometry_output(&self) -> bool {
        self.publish
            && !matches!(
                self.action,
                Action::Undo { .. }
                    | Action::UndoTo { .. }
                    | Action::CreateLayer { .. }
                    | Action::UpdateLayer { .. }
                    | Action::CreateGroup { .. }
                    | Action::UpdateGroup { .. }
                    | Action::Ungroup { .. }
                    | Action::InsertBlock { .. }
                    | Action::CreateBlock { .. }
                    | Action::DocumentSettings { .. }
            )
    }

    pub fn published_output_count(&self) -> usize {
        if !self.is_published_geometry_output() {
            return 0;
        }
        match &self.action {
            Action::Array { count, .. } => *count as usize,
            _ => 1,
        }
    }
}
impl Action {
    pub fn op_name(&self) -> &'static str {
        match self {
            Self::Undo { .. } => "undo",
            Self::UndoTo { .. } => "undo_to",
            Self::Point { .. } => "point",
            Self::Circle { .. } => "circle",
            Self::Curve { .. } => "curve",
            Self::Nurbs { .. } => "nurbs",
            Self::NurbsSurface { .. } => "nurbs_surface",
            Self::Box { .. } => "box",
            Self::Sphere { .. } => "sphere",
            Self::Cylinder { .. } => "cylinder",
            Self::Cone { .. } => "cone",
            Self::Transform { .. } => "transform",
            Self::Mirror { .. } => "mirror",
            Self::Array { .. } => "array",
            Self::Revolve { .. } => "revolve",
            Self::Pipe { .. } => "pipe",
            Self::Extrude { .. } => "extrude",
            Self::Boolean { .. } => "boolean",
            Self::Loft { .. } => "loft",
            Self::Join { .. } => "join",
            Self::Cap { .. } => "cap",
            Self::Bevel { .. } => "bevel",
            Self::Thickness { .. } => "thickness",
            Self::Outline { .. } => "outline",
            Self::OffsetCurve { .. } => "offset_curve",
            Self::SplitCurve { .. } => "split_curve",
            Self::TrimCurve { .. } => "trim_curve",
            Self::Attributes { .. } => "attributes",
            Self::CreateLayer { .. } => "create_layer",
            Self::UpdateLayer { .. } => "update_layer",
            Self::CreateGroup { .. } => "create_group",
            Self::Command { .. } => "command",
            Self::UpdateGroup { .. } => "update_group",
            Self::Ungroup { .. } => "ungroup",
            Self::InsertBlock { .. } => "insert_block",
            Self::CreateBlock { .. } => "create_block",
            Self::DocumentSettings { .. } => "document_settings",
        }
    }

    fn attributes_verified(&self, fact: &Value) -> bool {
        let Self::Attributes {
            name,
            layer_id,
            color,
            visible,
            user_text,
            ..
        } = self
        else {
            return true;
        };
        let attrs = &fact["attributes"];
        user_text.as_ref().is_none_or(|edits| {
            edits.iter().all(|(k, v)| match v {
                Some(v) => attrs["user_text"][k] == *v,
                None => attrs["user_text"].get(k).is_none_or(Value::is_null),
            })
        }) && name.as_ref().is_none_or(|n| fact["name"] == *n)
            && layer_id.as_ref().is_none_or(|id| attrs["layer_id"] == *id)
            && visible.is_none_or(|v| attrs["visible"] == v)
            && color.is_none_or(|rgb| {
                attrs["color"] == json!([rgb[0], rgb[1], rgb[2], 255])
                    && attrs["color_source"]
                        .as_str()
                        .is_some_and(|s| s == "ObjectColorSource.ColorFromObject")
            })
    }

    pub fn references(&self) -> Vec<&str> {
        match self {
            Self::Transform { source, .. }
            | Self::Mirror { source, .. }
            | Self::Array { source, .. }
            | Self::Extrude { source, .. }
            | Self::Bevel { source, .. }
            | Self::Thickness { source, .. }
            | Self::Outline { source }
            | Self::Attributes { source, .. } => vec![source],
            Self::Pipe { source, .. }
            | Self::Revolve { source, .. }
            | Self::OffsetCurve { source, .. }
            | Self::SplitCurve { source, .. } => vec![source],
            Self::TrimCurve { source, cutter, .. } => vec![source, cutter],
            Self::Boolean { left, right, .. } => vec![left, right],
            Self::Loft { sections } => sections.iter().map(String::as_str).collect(),
            Self::Join { sources } => sources.iter().map(String::as_str).collect(),
            Self::CreateGroup { object_ids, .. } | Self::CreateBlock { object_ids, .. } => {
                object_ids.iter().map(String::as_str).collect()
            }
            Self::Command { objects, .. } => objects.iter().map(String::as_str).collect(),
            Self::UpdateGroup { add, remove, .. } => add
                .iter()
                .chain(remove.iter())
                .map(String::as_str)
                .collect(),
            Self::Ungroup { .. } => vec![],
            Self::Cap { source } => vec![source],
            _ => vec![],
        }
    }
    #[cfg(test)]
    fn validate(&self, tol: f64) -> bool {
        self.validate_reason(tol).is_ok()
    }
    pub(crate) fn validate_reason(&self, tol: f64) -> Result<(), &'static str> {
        match self {
            Self::Mirror { origin, normal, .. } => {
                crate::mirror_array::validate_mirror(origin, normal)
            }
            Self::Array {
                kind,
                count,
                offset,
                axis_origin,
                axis_direction,
                angle_degrees,
                ..
            } => crate::mirror_array::validate_array(
                *kind,
                *count,
                offset.as_ref(),
                axis_origin.as_ref(),
                axis_direction.as_ref(),
                *angle_degrees,
                tol,
            ),
            Self::Attributes {
                name: Some(name), ..
            } if name.len() > ATTRIBUTE_NAME_MAX_BYTES => Err("attributes_name_over_96_bytes"),
            _ => {
                if self.validate_inner(tol) {
                    Ok(())
                } else {
                    Err("invalid_modeling_step")
                }
            }
        }
    }
    fn validate_inner(&self, tol: f64) -> bool {
        match self {
            Self::Mirror { .. } | Self::Array { .. } => true,
            Self::Undo { .. } => true,
            Self::UndoTo { step_id } => *step_id > 0,
            Self::Attributes {
                name,
                layer_id,
                color,
                visible,
                user_text,
                ..
            } => {
                (name.is_some()
                    || layer_id.is_some()
                    || color.is_some()
                    || visible.is_some()
                    || user_text.is_some())
                    && name.as_ref().is_none_or(|n| {
                        !n.trim().is_empty()
                            && n.len() <= ATTRIBUTE_NAME_MAX_BYTES
                            && !n.chars().any(char::is_control)
                    })
                    && layer_id.as_ref().is_none_or(|id| catalog::uuid(id))
            }
            Self::CreateLayer {
                name, parent_id, ..
            } => {
                crate::workspace::valid_layer_name(name)
                    && parent_id
                        .as_deref()
                        .is_none_or(crate::workspace::valid_parent_id)
            }
            Self::UpdateLayer {
                layer_id,
                name,
                color,
                visible,
                locked,
                make_current,
            } => {
                crate::workspace::valid_parent_id(layer_id)
                    && (name.is_some()
                        || color.is_some()
                        || visible.is_some()
                        || locked.is_some()
                        || *make_current == Some(true))
                    && name
                        .as_deref()
                        .is_none_or(crate::workspace::valid_layer_name)
                    && !(*make_current == Some(true)
                        && (*visible == Some(false) || *locked == Some(true)))
            }
            Self::Outline { .. } => true,
            Self::OffsetCurve {
                distance,
                plane_normal,
                ..
            } => positive(distance.abs(), tol) && direction(plane_normal),
            Self::SplitCurve { parameters, .. } => {
                if !(1..=32).contains(&parameters.len())
                    || !parameters
                        .iter()
                        .all(|u| u.is_finite() && *u > 1e-7 && *u < 0.999_999_9)
                {
                    return false;
                }
                let mut sorted = parameters.clone();
                sorted.sort_by(f64::total_cmp);
                sorted.windows(2).all(|w| w[1] - w[0] > 1e-7)
            }
            Self::TrimCurve {
                source,
                cutter,
                keep_point,
            } => source != cutter && vector(keep_point),
            Self::Revolve {
                axis_start,
                axis_end,
                start_degrees,
                end_degrees,
                ..
            } => {
                vector(axis_start)
                    && vector(axis_end)
                    && direction(&std::array::from_fn(|i| axis_end[i] - axis_start[i]))
                    && start_degrees.is_finite()
                    && end_degrees.is_finite()
                    && start_degrees.abs() <= 360.
                    && end_degrees.abs() <= 720.
                    && end_degrees - start_degrees > 1e-6
                    && end_degrees - start_degrees <= 360.
            }
            Self::Pipe { radius, .. } => positive(*radius, tol),
            Self::Bevel {
                source,
                size,
                edges,
                ..
            } => validate_bevel_step(source, *size, edges.as_deref(), tol).is_ok(),
            Self::Thickness { distance, .. } => positive(*distance, tol),
            Self::Point { point } => vector(point),
            Self::Circle { center, radius } | Self::Sphere { center, radius } => {
                vector(center) && positive(*radius, tol)
            }
            Self::Cylinder {
                center,
                radius,
                height,
            }
            | Self::Cone {
                center,
                radius,
                height,
            } => vector(center) && positive(*radius, tol) && positive(*height, tol),
            Self::Box { origin, size } => vector(origin) && size.iter().all(|v| positive(*v, tol)),
            Self::Nurbs {
                degree,
                points,
                knots,
                ..
            } => {
                (2..=7).contains(degree)
                    && points.len() > *degree
                    && points.len() <= 64
                    && knots.len() == points.len() + degree - 1
                    && knots.iter().all(|k| bounded(*k))
                    && knots.windows(2).all(|k| k[0] <= k[1])
                    && knots[*degree - 1] < knots[points.len() - 1]
                    && points.iter().all(|p| {
                        p.iter().all(|x| x.is_finite() && x.abs() <= 1e9)
                            && p[3] >= 1e-9
                            && p[3] <= 1e9
                            && p[..3].iter().all(|x| bounded(x / p[3]))
                    })
            }
            Self::NurbsSurface {
                degree_u,
                degree_v,
                points,
                knots_u,
                knots_v,
            } => {
                // OURS: provider budget, not SDK degree/count limits. Rows are U, columns V.
                let nu = points.len();
                let nv = points.first().map_or(0, Vec::len);
                let knots_valid = |degree: usize, count: usize, knots: &[f64]| {
                    (1..=7).contains(&degree)
                        && count > degree
                        && count <= 32
                        && knots.len() == count + degree + 1
                        && knots.iter().all(|k| bounded(*k))
                        && knots.windows(2).all(|k| k[0] <= k[1])
                        && knots[degree] < knots[count]
                        && knots
                            .iter()
                            .enumerate()
                            .all(|(i, k)| i < degree + 1 || *k != knots[i - degree - 1])
                };
                nu * nv <= 256
                    && knots_valid(*degree_u, nu, knots_u)
                    && knots_valid(*degree_v, nv, knots_v)
                    && points.iter().all(|row| {
                        row.len() == nv
                            && row.iter().all(|p| {
                                p.iter().all(|x| bounded(*x))
                                    && p[3] >= 1e-9
                                    && p[3] <= 1e9
                                    && p[..3].iter().all(|x| bounded(x / p[3]))
                            })
                    })
            }
            Self::Curve { points, closed } => {
                (4..=256).contains(&points.len())
                    && points.iter().all(vector)
                    && points.windows(2).all(|p| p[0] != p[1])
                    && (!closed || points.first() != points.last())
            }
            Self::Transform {
                translation,
                scale,
                center,
                rotation_degrees,
                axis,
                ..
            } => {
                vector(translation)
                    && vector(center)
                    && scale.iter().all(|v| positive(*v, 0.))
                    && bounded(*rotation_degrees)
                    && direction(axis)
            }
            Self::Extrude {
                distance,
                direction: v,
                ..
            } => positive(distance.abs(), tol) && direction(v),
            Self::Boolean { left, right, .. } => left != right,
            Self::Loft { sections } => (2..=16).contains(&sections.len()),
            Self::Join { sources } => {
                (2..=16).contains(&sources.len())
                    && sources.iter().all(|r| !r.is_empty() && r.len() <= 48)
                    && sources.len()
                        == sources
                            .iter()
                            .collect::<std::collections::HashSet<_>>()
                            .len()
            }
            Self::Cap { .. } => true,
            Self::CreateGroup { object_ids, name } => {
                (1..=MAX_GROUP_MEMBERS).contains(&object_ids.len())
                    && object_ids.iter().all(|id| non_nil_uuid(id))
                    && name.as_ref().is_none_or(|n| valid_group_name(n))
            }
            Self::Command {
                name,
                options,
                points,
                objects,
            } => crate::allowlisted_commands::validate_command_action(
                name, options, points, objects, tol,
            )
            .is_ok(),
            Self::UpdateGroup {
                group_id,
                add,
                remove,
            } => {
                non_nil_uuid(group_id)
                    && (!add.is_empty() || !remove.is_empty())
                    && add.len() <= MAX_GROUP_MEMBERS
                    && remove.len() <= MAX_GROUP_MEMBERS
                    && add.iter().all(|id| non_nil_uuid(id))
                    && remove.iter().all(|id| non_nil_uuid(id))
                    && unique_disjoint_uuids(add, remove)
            }
            Self::Ungroup { group_id } => non_nil_uuid(group_id),
            Self::InsertBlock {
                definition,
                point,
                rotation_degrees,
                axis,
                scale,
            } => {
                !definition.is_empty()
                    && definition.len() <= MAX_BLOCK_NAME
                    && !definition.chars().any(char::is_control)
                    && vector(point)
                    && bounded(*rotation_degrees)
                    && direction(axis)
                    && scale.iter().all(|v| positive(*v, 0.))
            }
            Self::CreateBlock {
                name,
                object_ids,
                base_point,
            } => {
                valid_group_name(name)
                    && (1..=MAX_BLOCK_SOURCES).contains(&object_ids.len())
                    && object_ids.iter().all(|id| non_nil_uuid(id))
                    && unique_disjoint_uuids(object_ids, &[])
                    && vector(base_point)
            }
            Self::DocumentSettings {
                unit_system,
                scale_geometry,
                absolute_tolerance,
                angle_tolerance_degrees,
                relative_tolerance,
            } => crate::document_settings::validate_action_fields(
                unit_system.as_deref(),
                *scale_geometry,
                *absolute_tolerance,
                *angle_tolerance_degrees,
                *relative_tolerance,
            )
            .is_ok(),
        }
    }
}
fn pair_published_objects<'a>(
    published: &[&'a Step],
    objects: &'a [Value],
) -> Result<Vec<(&'a Step, &'a [Value])>, &'static str> {
    let mut paired = Vec::with_capacity(published.len());
    let mut cursor = 0usize;
    for &step in published {
        if cursor >= objects.len() {
            return Err("modeling_receipt_invalid");
        }
        if let Action::SplitCurve { parameters, .. } = &step.action {
            let start = cursor;
            while let Some(fact) = objects.get(cursor) {
                if fact.get("step").and_then(Value::as_str) == Some(step.id.as_str()) {
                    cursor += 1;
                } else {
                    break;
                }
            }
            let slice = objects
                .get(start..cursor)
                .ok_or("modeling_receipt_invalid")?;
            if slice.is_empty() || slice.len() > parameters.len() + 1 {
                return Err("modeling_receipt_invalid");
            }
            paired.push((step, slice));
        } else {
            // Array publishes `count` copies; every other step publishes one.
            let n = step.published_output_count().max(1);
            let slice = objects
                .get(cursor..cursor + n)
                .ok_or("modeling_receipt_invalid")?;
            cursor += n;
            paired.push((step, slice));
        }
    }
    if cursor != objects.len() {
        return Err("modeling_receipt_invalid");
    }
    Ok(paired)
}
/// One expected step per published receipt object, in order (split_curve
/// steps publish a variable run of pieces; array steps publish `count`).
fn expected_output_steps<'a>(
    steps: &'a [Step],
    objects: &'a [Value],
) -> Result<Vec<&'a Step>, &'static str> {
    let published: Vec<&Step> = steps
        .iter()
        .filter(|s| s.published_output_count() > 0)
        .collect();
    let mut expected = Vec::with_capacity(objects.len());
    for (step, slice) in pair_published_objects(&published, objects)? {
        expected.extend(std::iter::repeat_n(step, slice.len()));
    }
    Ok(expected)
}
impl Batch {
    pub fn validate(&self, tolerance: f64) -> Result<(), &'static str> {
        if self.label.trim().is_empty()
            || self.label.len() > 128
            || self.label.chars().any(char::is_control)
            || self.steps.is_empty()
            || self.steps.len() > MAX_STEPS
            || serde_json::to_vec(self).map_err(|_| "invalid_batch")?.len() > MAX_BATCH_BYTES
        {
            return Err("batch_budget");
        }
        if self
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::Undo { .. }))
            && (self.steps.len() != 1 || !self.steps[0].publish || self.steps[0].replace.is_some())
        {
            return Err("undo_must_be_separate_batch");
        }
        if self
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::UndoTo { .. }))
            && (self.steps.len() != 1 || !self.steps[0].publish || self.steps[0].replace.is_some())
        {
            return Err("undo_to_must_be_separate_batch");
        }
        if self
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::CreateLayer { .. }))
            && (self.steps.len() != 1 || !self.steps[0].publish || self.steps[0].replace.is_some())
        {
            return Err("create_layer_must_be_separate_batch");
        }
        if self
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::UpdateLayer { .. }))
            && !matches!(
                self.steps.as_slice(),
                [step] if step.publish && step.replace.is_none()
            )
        {
            return Err("update_layer_must_be_separate_batch");
        }
        if self
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::CreateGroup { .. }))
            && (self.steps.len() != 1 || !self.steps[0].publish || self.steps[0].replace.is_some())
        {
            return Err("create_group_must_be_separate_batch");
        }
        if self
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::UpdateGroup { .. }))
            && (self.steps.len() != 1 || !self.steps[0].publish || self.steps[0].replace.is_some())
        {
            return Err("update_group_must_be_separate_batch");
        }
        if self
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::Ungroup { .. }))
            && (self.steps.len() != 1 || !self.steps[0].publish || self.steps[0].replace.is_some())
        {
            return Err("ungroup_must_be_separate_batch");
        }
        if self
            .steps
            .iter()
            .any(|s| matches!(s.action, Action::DocumentSettings { .. }))
            && (self.steps.len() != 1 || !self.steps[0].publish || self.steps[0].replace.is_some())
        {
            return Err("document_settings_must_be_separate_batch");
        }
        for (code, block) in [
            ("insert_block_must_be_separate_batch", "insert_block"),
            ("create_block_must_be_separate_batch", "create_block"),
        ] {
            if self.steps.iter().any(|s| s.action.op_name() == block)
                && !matches!(
                    self.steps.as_slice(),
                    [step] if step.publish && step.replace.is_none()
                )
            {
                return Err(code);
            }
        }
        let mut ids = HashSet::new();
        let mut array_ids = HashSet::new();
        let mut split_step_ids = HashSet::new();
        let mut replaced = HashSet::new();
        for step in &self.steps {
            if let Action::Bevel {
                source,
                size,
                edges,
                ..
            } = &step.action
            {
                validate_bevel_step(source, *size, edges.as_deref(), tolerance)?;
            }
            if let Action::DocumentSettings {
                unit_system,
                scale_geometry,
                absolute_tolerance,
                angle_tolerance_degrees,
                relative_tolerance,
            } = &step.action
            {
                crate::document_settings::validate_action_fields(
                    unit_system.as_deref(),
                    *scale_geometry,
                    *absolute_tolerance,
                    *angle_tolerance_degrees,
                    *relative_tolerance,
                )?;
            }
            if let Action::UpdateLayer {
                layer_id,
                name,
                color,
                visible,
                locked,
                make_current,
            } = &step.action
            {
                if !crate::workspace::valid_parent_id(layer_id) {
                    return Err("invalid_layer_id");
                }
                if name.is_none()
                    && color.is_none()
                    && visible.is_none()
                    && locked.is_none()
                    && *make_current != Some(true)
                {
                    return Err("empty_layer_update");
                }
                if name
                    .as_deref()
                    .is_some_and(|n| !crate::workspace::valid_layer_name(n))
                {
                    return Err("invalid_layer_name");
                }
                if *make_current == Some(true) && *visible == Some(false) {
                    return Err("current_layer_cannot_be_hidden");
                }
                if *make_current == Some(true) && *locked == Some(true) {
                    return Err("current_layer_cannot_be_locked");
                }
            }
            if step.id.is_empty()
                || step.id.len() > 48
                || !step
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                || step.name.trim().is_empty()
                || step.name.len() > 96
                || step.name.chars().any(char::is_control)
            {
                return Err("invalid_modeling_step");
            }
            match &step.action {
                Action::Ungroup { group_id } if !non_nil_uuid(group_id) => {
                    return Err("invalid_group_id");
                }
                Action::UpdateGroup {
                    group_id,
                    add,
                    remove,
                } => {
                    if !non_nil_uuid(group_id) {
                        return Err("invalid_group_id");
                    }
                    if add.is_empty() && remove.is_empty() {
                        return Err("empty_group_update");
                    }
                    if add.len() > MAX_GROUP_MEMBERS || remove.len() > MAX_GROUP_MEMBERS {
                        return Err("invalid_modeling_step");
                    }
                    if add.iter().any(|id| !non_nil_uuid(id))
                        || remove.iter().any(|id| !non_nil_uuid(id))
                    {
                        return Err("invalid_object_id");
                    }
                    let mut seen_add = HashSet::with_capacity(add.len());
                    for id in add {
                        if !seen_add.insert(id.to_ascii_lowercase()) {
                            return Err("duplicate_group_member");
                        }
                    }
                    let mut seen_remove = HashSet::with_capacity(remove.len());
                    for id in remove {
                        let lower = id.to_ascii_lowercase();
                        if !seen_remove.insert(lower.clone()) {
                            return Err("duplicate_group_member");
                        }
                        if seen_add.contains(&lower) {
                            return Err("conflicting_group_member");
                        }
                    }
                }
                _ => {}
            }
            if let Action::Command {
                name,
                options,
                points,
                objects,
            } = &step.action
            {
                crate::allowlisted_commands::validate_command_action(
                    name, options, points, objects, tolerance,
                )?;
            } else {
                step.action.validate_reason(tolerance)?;
            }
            if matches!(step.action, Action::Array { .. }) {
                if !step.publish {
                    return Err("array_must_be_published");
                }
                if step.replace.is_some() {
                    return Err("array_cannot_replace_object");
                }
            }
            if let Action::Attributes {
                user_text: Some(edits),
                ..
            } = &step.action
            {
                user_text_limits(edits)?;
            }
            if matches!(step.action, Action::SplitCurve { .. }) && step.replace.is_some() {
                return Err("invalid_replacement");
            }
            if let Action::Attributes { source, .. } = &step.action
                && (!step.publish
                    || !catalog::uuid(source)
                    || step.replace.as_ref() != Some(source))
            {
                return Err("attributes_require_existing_replacement");
            }
            if let Action::CreateGroup { object_ids, .. } = &step.action {
                let mut seen = HashSet::with_capacity(object_ids.len());
                for id in object_ids {
                    if !seen.insert(id.to_ascii_lowercase()) {
                        return Err("duplicate_group_member");
                    }
                }
            }
            for source in step.action.references() {
                if array_ids.contains(source) {
                    return Err("array_step_cannot_be_single_source");
                }
                if split_step_ids.contains(source) {
                    return Err("split_curve_reference_ambiguous");
                }
                if !ids.contains(source) && !catalog::uuid(source) {
                    return Err("unresolved_modeling_reference");
                }
            }
            if let Some(target) = &step.replace
                && (!step.publish || !catalog::uuid(target) || !replaced.insert(target))
            {
                return Err("invalid_replacement");
            }
            if !ids.insert(step.id.as_str()) {
                return Err("duplicate_modeling_step");
            }
            if matches!(step.action, Action::Array { .. }) {
                array_ids.insert(step.id.as_str());
            }
            if matches!(step.action, Action::SplitCurve { .. }) {
                split_step_ids.insert(step.id.as_str());
            }
        }
        if !self.steps.iter().any(|s| s.publish) {
            return Err("no_published_results");
        }
        Ok(())
    }
    pub fn check_output(&self, output: &Value, tolerance: f64) -> Result<(), &'static str> {
        self.check_output_with_source_volume(output, tolerance, None)
    }
    pub(crate) fn check_output_with_source_volume(
        &self,
        output: &Value,
        tolerance: f64,
        fallback_source_volume: Option<f64>,
    ) -> Result<(), &'static str> {
        if self.steps.len() == 1 && matches!(self.steps[0].action, Action::Undo { .. }) {
            return if output["applied"] == true
                && output["undo_performed"] == true
                && output["objects"] == json!([])
            {
                Ok(())
            } else {
                Err("modeling_receipt_invalid")
            };
        }
        if let [step] = self.steps.as_slice()
            && let Action::UndoTo { step_id } = &step.action
        {
            let (moved, other) = match output["direction"].as_str() {
                Some("undo") => ("undo_performed", "redo_performed"),
                Some("redo") => ("redo_performed", "undo_performed"),
                _ => return Err("modeling_receipt_invalid"),
            };
            let crossed = output["records"]
                .as_array()
                .is_some_and(|r| !r.is_empty() && r.iter().all(Value::is_string));
            return if output["applied"] == true
                && output["step_id"] == json!(step_id)
                && output[moved] == true
                && output.get(other).is_none_or(|v| v == false)
                && crossed
                && output["objects"] == json!([])
            {
                Ok(())
            } else {
                Err("modeling_receipt_invalid")
            };
        }
        if let [step] = self.steps.as_slice()
            && matches!(
                step.action,
                Action::InsertBlock { .. } | Action::CreateBlock { .. }
            )
        {
            return check_block_receipt(step, output);
        }
        if self.steps.len() == 1
            && let Action::CreateLayer {
                name,
                parent_id,
                color,
            } = &self.steps[0].action
        {
            let layer = &output["layer"];
            let expected_parent = match parent_id {
                Some(pid) => Value::String(pid.to_ascii_lowercase()),
                None => Value::Null,
            };
            let expected_color = color.unwrap_or([255, 255, 255]);
            let layer_id = layer["layer_id"]
                .as_str()
                .ok_or("modeling_layer_unverified")?;
            let actual_parent = layer["parent_id"]
                .as_str()
                .map(|s| Value::String(s.to_ascii_lowercase()))
                .unwrap_or_else(|| layer["parent_id"].clone());
            let valid = output["applied"] == true
                && output["objects"] == json!([])
                && layer["step"] == self.steps[0].id
                && crate::workspace::valid_parent_id(layer_id)
                && parent_id
                    .as_deref()
                    .is_none_or(|pid| !layer_id.eq_ignore_ascii_case(pid))
                && layer["name"] == *name
                && actual_parent == expected_parent
                && layer["color"]
                    == json!([expected_color[0], expected_color[1], expected_color[2], 255])
                && layer["visible"] == true
                && layer["locked"] == false
                && layer["inherited_visible"] == true
                && layer["inherited_locked"] == false
                && layer["object_count"] == 0;
            return if valid {
                Ok(())
            } else {
                Err("modeling_layer_unverified")
            };
        }
        if let [step] = self.steps.as_slice()
            && let Action::UpdateLayer {
                layer_id,
                name,
                color,
                visible,
                locked,
                make_current,
            } = &step.action
        {
            let layer = &output["layer"];
            let actual_id = layer["layer_id"]
                .as_str()
                .ok_or("modeling_layer_unverified")?;
            let actual_name = layer["name"].as_str().ok_or("modeling_layer_unverified")?;
            let actual_color = layer["color"]
                .as_array()
                .ok_or("modeling_layer_unverified")?;
            let actual_visible = layer["visible"]
                .as_bool()
                .ok_or("modeling_layer_unverified")?;
            let actual_locked = layer["locked"]
                .as_bool()
                .ok_or("modeling_layer_unverified")?;
            let actual_inherited_visible = layer["inherited_visible"]
                .as_bool()
                .ok_or("modeling_layer_unverified")?;
            let actual_inherited_locked = layer["inherited_locked"]
                .as_bool()
                .ok_or("modeling_layer_unverified")?;
            let actual_is_current = layer["is_current"]
                .as_bool()
                .ok_or("modeling_layer_unverified")?;
            let valid_color = actual_color.len() == 4
                && actual_color
                    .iter()
                    .all(|c| c.as_u64().is_some_and(|v| v <= 255));
            let valid = output["applied"] == true
                && output.get("undo_performed").is_none_or(|v| v == false)
                && output["objects"] == json!([])
                && layer["step"] == step.id
                && crate::workspace::valid_parent_id(actual_id)
                && actual_id.eq_ignore_ascii_case(layer_id)
                && name.as_ref().is_none_or(|expected| {
                    crate::workspace::valid_layer_name(actual_name) && actual_name == expected
                })
                && valid_color
                && color.is_none_or(|rgb| layer["color"] == json!([rgb[0], rgb[1], rgb[2], 255]))
                && visible.is_none_or(|expected| actual_visible == expected)
                && locked.is_none_or(|expected| actual_locked == expected)
                && (*make_current != Some(true)
                    || (actual_is_current
                        && actual_visible
                        && !actual_locked
                        && actual_inherited_visible
                        && !actual_inherited_locked))
                && (!actual_is_current || (actual_visible && !actual_locked))
                && layer.get("parent_id").is_some_and(|pid| {
                    pid.is_null()
                        || pid.as_str().is_some_and(|s| {
                            crate::workspace::valid_parent_id(s)
                                && !s.eq_ignore_ascii_case(actual_id)
                        })
                });
            return if valid {
                Ok(())
            } else {
                Err("modeling_layer_unverified")
            };
        }
        if self.steps.len() == 1
            && let Action::CreateGroup { object_ids, name } = &self.steps[0].action
        {
            if output["applied"] != true || output["objects"] != json!([]) {
                return Err("modeling_receipt_invalid");
            }
            let group = &output["group"];
            let gid = group["group_id"]
                .as_str()
                .ok_or("modeling_group_unverified")?;
            let actual_name = group["name"].as_str().ok_or("modeling_group_unverified")?;
            let members = group["member_ids"]
                .as_array()
                .ok_or("modeling_group_unverified")?;
            let expected_members: Vec<String> =
                object_ids.iter().map(|s| s.to_ascii_lowercase()).collect();
            let mut actual_members = Vec::with_capacity(members.len());
            let mut seen = HashSet::with_capacity(members.len());
            for m in members {
                let id = m.as_str().ok_or("modeling_group_unverified")?;
                if !canonical_non_nil_uuid(id) || !seen.insert(id) {
                    return Err("modeling_group_unverified");
                }
                actual_members.push(id.to_string());
            }
            if group["step"] != self.steps[0].id
                || group["identity_scope"] != GROUP_IDENTITY_SCOPE
                || !canonical_non_nil_uuid(gid)
                || !valid_group_name(actual_name)
                || name
                    .as_ref()
                    .is_some_and(|expected| actual_name != expected)
                || group["member_count"].as_u64() != Some(expected_members.len() as u64)
                || actual_members != expected_members
            {
                return Err("modeling_group_unverified");
            }
            return Ok(());
        }
        if self.steps.len() == 1
            && let Action::UpdateGroup {
                group_id,
                add,
                remove,
            } = &self.steps[0].action
        {
            if output["applied"] != true || output["objects"] != json!([]) {
                return Err("modeling_receipt_invalid");
            }
            let group = &output["group"];
            let gid = group["group_id"]
                .as_str()
                .ok_or("modeling_group_unverified")?;
            let actual_name = group["name"].as_str().ok_or("modeling_group_unverified")?;
            let added = group["added_ids"]
                .as_array()
                .ok_or("modeling_group_unverified")?;
            let removed = group["removed_ids"]
                .as_array()
                .ok_or("modeling_group_unverified")?;
            let members = group["member_ids"]
                .as_array()
                .ok_or("modeling_group_unverified")?;
            let (actual_added, _) = collect_canonical_uuids(added)?;
            let (actual_removed, _) = collect_canonical_uuids(removed)?;
            let (actual_members, member_set) = collect_canonical_uuids(members)?;
            let expected_added: Vec<String> = add.iter().map(|s| s.to_ascii_lowercase()).collect();
            let expected_removed: Vec<String> =
                remove.iter().map(|s| s.to_ascii_lowercase()).collect();
            if group["step"] != self.steps[0].id
                || group["identity_scope"] != GROUP_IDENTITY_SCOPE
                || !canonical_non_nil_uuid(gid)
                || gid != group_id.to_ascii_lowercase()
                || !valid_existing_group_name(actual_name)
                || actual_added != expected_added
                || actual_removed != expected_removed
                || !expected_added.iter().all(|id| member_set.contains(id))
                || expected_removed.iter().any(|id| member_set.contains(id))
                || group["member_count"].as_u64() != Some(actual_members.len() as u64)
                || group["group_retained"] != json!(true)
            {
                return Err("modeling_group_unverified");
            }
            return Ok(());
        }
        if self.steps.len() == 1
            && let Action::Ungroup { group_id } = &self.steps[0].action
        {
            if output["applied"] != true || output["objects"] != json!([]) {
                return Err("modeling_receipt_invalid");
            }
            let group = &output["group"];
            let gid = group["group_id"]
                .as_str()
                .ok_or("modeling_group_unverified")?;
            let actual_name = group["name"].as_str().ok_or("modeling_group_unverified")?;
            let removed = group["removed_ids"]
                .as_array()
                .ok_or("modeling_group_unverified")?;
            let (actual_removed, _) = collect_canonical_uuids(removed)?;
            if group["step"] != self.steps[0].id
                || group["identity_scope"] != GROUP_IDENTITY_SCOPE
                || !canonical_non_nil_uuid(gid)
                || gid != group_id.to_ascii_lowercase()
                || !valid_existing_group_name(actual_name)
                || actual_removed.is_empty()
                || group["member_ids"] != json!([])
                || group["member_count"] != json!(0)
                || group["group_retained"] != json!(true)
            {
                return Err("modeling_group_unverified");
            }
            return Ok(());
        }
        if self.steps.len() == 1 && matches!(self.steps[0].action, Action::DocumentSettings { .. })
        {
            return crate::document_settings::check_receipt_fields(
                &self.steps[0].id,
                &self.steps[0].action,
                output,
            );
        }
        let objects = output["objects"]
            .as_array()
            .ok_or("modeling_receipt_invalid")?;
        let published: Vec<&Step> = self
            .steps
            .iter()
            .filter(|s| s.published_output_count() > 0)
            .collect();
        if output["applied"] != true {
            return Err("modeling_receipt_invalid");
        }
        let paired = pair_published_objects(&published, objects)?;
        let mut ids = HashSet::new();
        let mut array_groups: Vec<(&Step, Vec<&Value>)> = Vec::new();
        let mut expected_steps: Vec<&Step> = Vec::new();
        for (step, slice) in paired {
            expected_steps.extend(std::iter::repeat_n(step, slice.len()));
            if let Action::SplitCurve { source, parameters } = &step.action {
                let first = slice.first().ok_or("modeling_curve_unverified")?;
                let source_length = first["source_length"]
                    .as_f64()
                    .ok_or("modeling_curve_unverified")?;
                if !source_length.is_finite() || source_length <= 0.0 {
                    return Err("modeling_curve_unverified");
                }
                let source_closed = first["source_closed"]
                    .as_bool()
                    .ok_or("modeling_curve_unverified")?;
                if let Some(expected_closed) = self.direct_curve_closure(source)
                    && source_closed != expected_closed
                {
                    return Err("modeling_curve_unverified");
                }
                if source_closed {
                    if slice.len() != parameters.len() {
                        return Err("modeling_curve_unverified");
                    }
                    if slice.len() == 1 && first["seam_opened"] != true {
                        return Err("modeling_curve_unverified");
                    }
                } else if slice.len() < 2 || slice.len() != parameters.len() + 1 {
                    return Err("modeling_curve_unverified");
                }
                let disallow_polyline = self.curve_lineage_forbids_polyline(source, first);
                let mut joined_length = 0.0;
                for (piece_idx, fact) in slice.iter().enumerate() {
                    let id = fact["object_id"]
                        .as_str()
                        .ok_or("modeling_receipt_invalid")?;
                    let bounds: [[f64; 3]; 2] = serde_json::from_value(fact["bounds"].clone())
                        .map_err(|_| "modeling_receipt_invalid")?;
                    if !catalog::uuid(id)
                        || !ids.insert(id)
                        || fact["valid"] != true
                        || fact["step"] != step.id
                        || !bounds.iter().all(vector)
                        || (0..3).any(|i| bounds[0][i] > bounds[1][i])
                    {
                        return Err("modeling_receipt_invalid");
                    }
                    let row_source_length = fact["source_length"]
                        .as_f64()
                        .ok_or("modeling_curve_unverified")?;
                    if !row_source_length.is_finite()
                        || (row_source_length - source_length).abs() > 1e-9 * source_length.max(1.0)
                        || fact["source_closed"].as_bool() != Some(source_closed)
                    {
                        return Err("modeling_curve_unverified");
                    }
                    if fact["piece_index"].as_u64() != Some(piece_idx as u64)
                        || fact["piece_count"].as_u64() != Some(slice.len() as u64)
                        || fact["solid"] == true
                        || fact["degree"].as_u64().is_none_or(|d| d < 1)
                        || fact["type"] == "Mesh"
                        || (disallow_polyline && fact["type"] == "PolylineCurve")
                    {
                        return Err("modeling_curve_unverified");
                    }
                    let piece_len = fact["length"].as_f64().ok_or("modeling_curve_unverified")?;
                    if !piece_len.is_finite() || piece_len <= 0.0 {
                        return Err("modeling_curve_unverified");
                    }
                    joined_length += piece_len;
                }
                let len_tol = tolerance.max(1e-6).max(source_length * 1e-6);
                if (joined_length - source_length).abs() > len_tol {
                    return Err("modeling_curve_unverified");
                }
                continue;
            }
        }
        for (fact, step) in objects.iter().zip(&expected_steps) {
            if matches!(step.action, Action::SplitCurve { .. }) {
                continue;
            }
            let id = fact["object_id"]
                .as_str()
                .ok_or("modeling_receipt_invalid")?;
            let bounds: [[f64; 3]; 2] = serde_json::from_value(fact["bounds"].clone())
                .map_err(|_| "modeling_receipt_invalid")?;
            if !catalog::uuid(id)
                || !ids.insert(id)
                || fact["valid"] != true
                || fact["step"] != step.id
                || !bounds.iter().all(vector)
                || (0..3).any(|i| bounds[0][i] > bounds[1][i])
            {
                return Err("modeling_receipt_invalid");
            }
            let near = |a: f64, b: f64| (a - b).abs() <= tolerance.max(1e-7).max(b.abs() * 1e-7);
            let expected = match &step.action {
                Action::Box { origin, size } => Some((
                    *origin,
                    [
                        origin[0] + size[0],
                        origin[1] + size[1],
                        origin[2] + size[2],
                    ],
                    Some(size.iter().product::<f64>()),
                )),
                Action::Sphere { center, radius } => Some((
                    [center[0] - radius, center[1] - radius, center[2] - radius],
                    [center[0] + radius, center[1] + radius, center[2] + radius],
                    Some(4. / 3. * std::f64::consts::PI * radius.powi(3)),
                )),
                Action::Circle { center, radius } => Some((
                    [center[0] - radius, center[1] - radius, center[2]],
                    [center[0] + radius, center[1] + radius, center[2]],
                    None,
                )),
                Action::OffsetCurve {
                    source, distance, ..
                } => self
                    .steps
                    .iter()
                    .find(|s| s.id == *source)
                    .and_then(|s| match s.action {
                        Action::Circle { center, radius } if radius + distance > 0.0 => {
                            let new_r = radius + distance;
                            Some((
                                [center[0] - new_r, center[1] - new_r, center[2]],
                                [center[0] + new_r, center[1] + new_r, center[2]],
                                None,
                            ))
                        }
                        _ => None,
                    }),
                Action::Cylinder {
                    center,
                    radius,
                    height,
                }
                | Action::Cone {
                    center,
                    radius,
                    height,
                } => Some((
                    [center[0] - radius, center[1] - radius, center[2]],
                    [center[0] + radius, center[1] + radius, center[2] + height],
                    Some(
                        std::f64::consts::PI * radius * radius * height
                            / if matches!(step.action, Action::Cone { .. }) {
                                3.
                            } else {
                                1.
                            },
                    ),
                )),
                _ => None,
            };
            if let Some((min, max, volume)) = expected
                && ((0..3).any(|i| !near(bounds[0][i], min[i]) || !near(bounds[1][i], max[i]))
                    || volume.is_some_and(|v| fact["volume"].as_f64().is_none_or(|n| !near(n, v))))
            {
                return Err("modeling_dimensions_unverified");
            }
            if let Action::NurbsSurface {
                degree_u,
                degree_v,
                points,
                ..
            } = &step.action
            {
                let surface = &fact["surface_data"];
                if fact["type"] != "Brep"
                    || surface["available"] != true
                    || surface["degree_u"] != *degree_u
                    || surface["degree_v"] != *degree_v
                    || surface["count_u"] != points.len()
                    || surface["count_v"] != points[0].len()
                {
                    return Err("modeling_surface_unverified");
                }
            }
            if let Action::Nurbs { degree, closed, .. } = &step.action
                && (fact["degree"] != *degree || fact["closed"] != *closed)
            {
                return Err("modeling_curve_unverified");
            }
            if matches!(step.action, Action::Curve { .. })
                && (fact["degree"].as_u64().is_none_or(|d| d < 3))
            {
                return Err("modeling_curve_unverified");
            }
            if let Action::OffsetCurve { source, .. } = &step.action {
                if fact["solid"] == true
                    || fact["degree"].as_u64().is_none_or(|d| d < 1)
                    || fact["type"] == "Mesh"
                {
                    return Err("modeling_curve_unverified");
                }
                if let Some(src) = self.steps.iter().find(|s| s.id == *source)
                    && let Action::Circle { .. } = src.action
                {
                    if fact["type"] != "NurbsCurve" || fact["degree"] != 2 || fact["closed"] != true
                    {
                        return Err("modeling_curve_unverified");
                    }
                    if let Some(nurbs) = fact.get("nurbs").filter(|v| !v.is_null()) {
                        let rational = nurbs["points"].as_array().is_some_and(|pts| {
                            pts.iter().any(|p| {
                                p.get(3)
                                    .and_then(Value::as_f64)
                                    .is_some_and(|w| (w - 1.0).abs() > 1e-6)
                            })
                        });
                        if nurbs["available"] != true || nurbs["degree"] != 2 || !rational {
                            return Err("modeling_curve_unverified");
                        }
                    }
                } else if self.curve_lineage_forbids_polyline(source, fact)
                    && fact["type"] == "PolylineCurve"
                {
                    return Err("modeling_curve_unverified");
                }
            }
            if let Action::TrimCurve { source, .. } = &step.action {
                if fact["solid"] == true
                    || fact["degree"].as_u64().is_none_or(|d| d < 1)
                    || fact["type"] == "Mesh"
                {
                    return Err("modeling_curve_unverified");
                }
                if self.curve_lineage_forbids_polyline(source, fact)
                    && fact["type"] == "PolylineCurve"
                {
                    return Err("modeling_curve_unverified");
                }
            }
            if matches!(step.action, Action::Cap { .. }) && fact["solid"] != true {
                return Err("modeling_cap_solid_unverified");
            }
            if matches!(step.action, Action::Cap { .. }) && fact["airtight"] != true {
                return Err("modeling_cap_solid_unverified");
            }
            if let Action::Command {
                name,
                options,
                points,
                ..
            } = &step.action
            {
                crate::allowlisted_commands::verify_command_receipt(
                    name, options, points, fact, tolerance,
                )?;
            }
            if let Action::Bevel { chamfer, edges, .. } = &step.action {
                verify_bevel_receipt(*chamfer, edges.as_deref(), fact)?;
            }
            if let Action::Mirror { source, .. } = &step.action {
                let hint = crate::mirror_array::source_hint_for_step(self, source);
                crate::mirror_array::verify_mirror_receipt(step, fact, hint.as_ref(), tolerance)?;
            }
            if matches!(step.action, Action::Array { .. }) {
                if let Some((prev_step, prev_facts)) = array_groups.last_mut()
                    && prev_step.id == step.id
                {
                    prev_facts.push(fact);
                } else {
                    array_groups.push((step, vec![fact]));
                }
            }
            self.check_cylinder_subtraction(step, output, fact, tolerance, fallback_source_volume)?;
        }
        for (array_step, array_facts) in array_groups {
            if let Action::Array { source, .. } = &array_step.action {
                let hint = crate::mirror_array::source_hint_for_step(self, source);
                crate::mirror_array::verify_array_receipt(
                    array_step,
                    &array_facts,
                    hint.as_ref(),
                    tolerance,
                )?;
            }
        }
        Ok(())
    }
    fn root_curve_step<'a>(&'a self, mut id: &'a str) -> Option<&'a Step> {
        for _ in 0..self.steps.len() {
            let step = self.steps.iter().find(|s| s.id == id)?;
            match &step.action {
                Action::OffsetCurve { source, .. }
                | Action::TrimCurve { source, .. }
                | Action::Transform { source, .. } => id = source.as_str(),
                _ => return Some(step),
            }
        }
        None
    }
    fn direct_curve_closure<'a>(&'a self, mut id: &'a str) -> Option<bool> {
        for _ in 0..self.steps.len() {
            let step = self.steps.iter().find(|s| s.id == id)?;
            match &step.action {
                Action::Circle { .. } => return Some(true),
                Action::Curve { closed, .. } | Action::Nurbs { closed, .. } => {
                    return Some(*closed);
                }
                Action::OffsetCurve { source, .. } | Action::Transform { source, .. } => {
                    id = source.as_str();
                }
                Action::TrimCurve { .. } => return Some(false),
                _ => return None,
            }
        }
        None
    }
    fn curve_lineage_forbids_polyline(&self, source_id: &str, fact: &Value) -> bool {
        if let Some(root) = self.root_curve_step(source_id) {
            return matches!(
                root.action,
                Action::Circle { .. } | Action::Curve { .. } | Action::Nurbs { .. }
            );
        }
        fact.get("source_is_polyline").and_then(Value::as_bool) != Some(true)
    }
    pub(crate) fn check_cylinder_subtraction(
        &self,
        step: &Step,
        output: &Value,
        fact: &Value,
        tolerance: f64,
        fallback_source_volume: Option<f64>,
    ) -> Result<(), &'static str> {
        if !self.step_subtracts_cylinder(step) {
            return Ok(());
        }
        let source_vol = match fact.get("source_volume").filter(|v| !v.is_null()) {
            Some(v) => v.as_f64().ok_or("subtraction_evidence_unavailable")?,
            None => match output.get("source_volume").filter(|v| !v.is_null()) {
                Some(v) => v.as_f64().ok_or("subtraction_evidence_unavailable")?,
                None => fallback_source_volume.ok_or("subtraction_evidence_unavailable")?,
            },
        };
        let result_vol = fact["volume"].as_f64().ok_or("modeling_receipt_invalid")?;
        let min_removal = tolerance.max(1e-7).max(source_vol * 1e-7);
        if !source_vol.is_finite()
            || source_vol <= 0.0
            || !result_vol.is_finite()
            || source_vol - result_vol <= min_removal
        {
            return Err("absent_subtraction_not_reported_as_hole");
        }
        Ok(())
    }
    pub(crate) fn step_subtracts_cylinder(&self, step: &Step) -> bool {
        let Action::Boolean {
            right,
            kind: BooleanKind::Difference,
            ..
        } = &step.action
        else {
            return false;
        };
        let Some(right_step) = self.steps.iter().find(|s| s.id == *right) else {
            return false;
        };
        match &right_step.action {
            Action::Cylinder { .. } => true,
            Action::Transform { source, .. } => self
                .steps
                .iter()
                .find(|s| s.id == *source)
                .is_some_and(|s| matches!(s.action, Action::Cylinder { .. })),
            _ => false,
        }
    }
    pub fn targets(&self) -> Vec<String> {
        let mut targets = std::collections::BTreeSet::new();
        for s in &self.steps {
            for r in s.action.references() {
                if catalog::uuid(r) {
                    targets.insert(r.to_string());
                }
            }
            if let Some(r) = &s.replace {
                targets.insert(r.clone());
            }
        }
        targets.into_iter().collect()
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub document_session: String,
    pub fingerprint: String,
    pub units: String,
    pub tolerance: f64,
    pub command_idle: bool,
    pub undo_ready: bool,
    pub layer_available: bool,
    pub undo_top_serial: u64,
}
impl Context {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if self.document_session.is_empty()
            || self.document_session.len() > 256
            || self.fingerprint.len() != 64
            || !self.fingerprint.bytes().all(|c| c.is_ascii_hexdigit())
            || self.units.is_empty()
            || self.units.len() > 64
            || !self.tolerance.is_finite()
            || self.tolerance <= 0.
            || !self.command_idle
            || !self.undo_ready
            || !self.layer_available
        {
            return Err("modeling_context_unavailable");
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Ticket {
    pub owner: Token,
    pub call_id: String,
    pub serial: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Awaiting,
    Approved,
    Consumed,
    Finished,
}
struct Record {
    ticket: Ticket,
    batch: Batch,
    constraints: Option<crate::modeling_constraints::ConstraintEnvelope>,
    context: Context,
    deadline: Instant,
    state: State,
    result: Option<ToolResult>,
    require_planar: bool,
    local_error_fingerprints: Option<(Option<String>, Option<String>)>,
    scope_revision: Option<u64>,
}
#[derive(Default)]
pub struct Gate {
    mode: Mode,
    require_planar: bool,
    undo_requested: bool,
    last_undo_serial: Option<u64>,
    serial: u64,
    records: BTreeMap<String, Record>,
    timeline_events: Vec<crate::receipt_timeline::ModelingTransition>,
    scope: crate::scoped_authority::ScopeState,
    last_scope_violation: Option<crate::scoped_authority::ScopeViolation>,
    review_lifetime: Option<Duration>,
}
/// MEASURED: a staged modeling review lives 5 minutes.
const REVIEW_LIFETIME: Duration = Duration::from_secs(300);
impl Gate {
    /// Test hook: shorten (never lengthen) how long a new review lives, so expiry
    /// paths can be exercised without a 5-minute wait.
    #[doc(hidden)]
    pub fn shorten_review_lifetime_for_tests(&mut self, lifetime: Duration) {
        self.review_lifetime = Some(lifetime.min(REVIEW_LIFETIME));
    }
    pub fn request_intent(&mut self, text: &str) {
        let lower = text.to_ascii_lowercase();
        self.undo_requested = lower.trim() == "undo" || lower.trim_start().starts_with("undo ");
        let words: Vec<_> = lower.split(|c: char| !c.is_ascii_alphanumeric()).collect();
        self.require_planar = words.contains(&"2d")
            && !words.contains(&"3d")
            && !lower.contains("thick")
            && !lower.contains("extrud");
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
    pub fn evidence(&self) -> Value {
        let finished: Vec<_> = self
            .records
            .values()
            .filter(|r| r.result.is_some())
            .collect();
        let applied: Vec<_> = finished
            .iter()
            .filter(|r| {
                r.result
                    .as_ref()
                    .is_some_and(|v| !v.is_error && v.output["applied"] == true)
            })
            .collect();
        let last = finished.iter().max_by_key(|r| r.ticket.serial);
        let status=last.map(|r| {
            let result=r.result.as_ref().unwrap();
            if result.is_error {
                "CAD evidence: latest modeling batch did not produce a confirmed success. Inspect its result before retrying.".to_string()
            } else if matches!(r.batch.steps.first().map(|s| &s.action), Some(Action::UndoTo { .. })) {
                "CAD evidence: the document was returned to the approved history step.".to_string()
            } else if result.output["undo_performed"]==true {
                "CAD evidence: latest approved AI change was undone.".to_string()
            } else if result.output["layer"].is_object() {
                if matches!(
                    r.batch.steps.first().map(|s| &s.action),
                    Some(Action::UpdateLayer { .. })
                ) {
                    "CAD evidence: approved layer update was applied.".to_string()
                } else {
                    "CAD evidence: approved empty layer was created.".to_string()
                }
            } else if result.output["document_settings"].is_object() {
                let ds = &result.output["document_settings"];
                let units = ds["unit_system"].as_str().unwrap_or("unknown");
                if ds["geometry_scaled"].as_bool() == Some(true) {
                    format!(
                        "CAD evidence: approved document settings updated ({units}; geometry and exact masters scaled)."
                    )
                } else {
                    format!(
                        "CAD evidence: approved document settings updated ({units}; geometry not scaled)."
                    )
                }
            } else if result.output["group"].is_object() {
                if result.output["group"].get("added_ids").is_some() {
                    format!(
                        "CAD evidence: approved group updated ({} member(s)).",
                        result.output["group"]["member_count"].as_u64().unwrap_or(0)
                    )
                } else if result.output["group"].get("removed_ids").is_some() {
                    "CAD evidence: approved ungroup detached all members (group retained empty)."
                        .to_string()
                } else {
                    format!(
                        "CAD evidence: approved group created with {} member(s).",
                        result.output["group"]["member_count"].as_u64().unwrap_or(0)
                    )
                }
            } else {
                format!("CAD evidence: approved modeling batch applied; {} object result(s) measured at publication. Appearance was not verified.",result.output["objects"].as_array().map_or(0,Vec::len))
            }
        });
        json!({"scope":"publication_receipts","status_text":status,"known_batches":finished.len(),"applied_batches":applied.len(),
            "object_results":applied.iter().map(|r|r.result.as_ref().unwrap().output["objects"].as_array().map_or(0,Vec::len)).sum::<usize>(),
            "last_applied":last.is_some_and(|r|!r.result.as_ref().unwrap().is_error),
            "last_undo":last.is_some_and(|r|r.result.as_ref().unwrap().output["undo_performed"]==true),
            "last_objects":last.and_then(|r|r.result.as_ref().unwrap().output["objects"].as_array()).map_or(0,Vec::len),
            "current_geometry_verified":false,"visual_quality_evaluated":false})
    }
    fn expired_result(call_id: &str, consumed: bool) -> ToolResult {
        ToolResult {
            call_id: call_id.into(),
            is_error: true,
            output: json!({"code":"modeling_expired","applied":if consumed {Value::Null}else{json!(false)},"retry_safe":false}),
        }
    }
    fn lookup_value(r: &Record, call_id: &str, expired: bool, distinguish_consumed: bool) -> Value {
        if let Some(result) = &r.result {
            json!({"status":"finished","result":result})
        } else if expired {
            json!({"status":"finished","result":Self::expired_result(call_id, r.state == State::Consumed)})
        } else if distinguish_consumed && r.state == State::Consumed {
            json!({"status":"consumed","ticket":r.ticket,"expires_in_seconds":r.deadline.saturating_duration_since(Instant::now()).as_secs()})
        } else {
            json!({"status":"pending","ticket":r.ticket,"expires_in_seconds":r.deadline.saturating_duration_since(Instant::now()).as_secs()})
        }
    }
    pub(crate) fn peek_lookup(&self, call_id: &str) -> Option<Value> {
        let r = self.records.get(call_id)?;
        let expired = r.state != State::Finished && Instant::now() > r.deadline;
        Some(Self::lookup_value(r, call_id, expired, true))
    }
    pub fn lookup(&mut self, call_id: &str) -> Result<Value, &'static str> {
        let mut expired_event = None;
        let reply = {
            let r = self
                .records
                .get_mut(call_id)
                .ok_or("unknown_modeling_ticket")?;
            if r.state != State::Finished && Instant::now() > r.deadline {
                let consumed = r.state == State::Consumed;
                r.state = State::Finished;
                r.result = Some(ToolResult {
                    call_id: call_id.into(),
                    is_error: true,
                    output: json!({"code":"modeling_expired","applied":if consumed {Value::Null}else{json!(false)},"retry_safe":false}),
                });
                expired_event = Some(crate::receipt_timeline::ModelingTransition {
                    call_id: call_id.to_owned(),
                    state: if consumed {
                        State::Consumed
                    } else {
                        State::Finished
                    },
                    confirmed: false,
                    transition: "expired",
                    code: Some("modeling_expired"),
                    object_ids: Vec::new(),
                    undo_performed: false,
                    undo_serial: None,
                });
            }
            if let Some(result) = &r.result {
                json!({"status":"finished","result":result})
            } else {
                json!({"status":"pending","ticket":r.ticket,"expires_in_seconds":r.deadline.saturating_duration_since(Instant::now()).as_secs()})
            }
        };
        if let Some(event) = expired_event {
            self.timeline_events.push(event);
        }
        Ok(reply)
    }
    pub fn clear(&mut self) {
        self.records.clear();
        self.timeline_events.clear();
        self.require_planar = false;
        self.undo_requested = false;
        self.last_undo_serial = None;
        self.mode = Mode::Review;
        self.scope.clear();
        self.last_scope_violation = None;
    }
    pub fn set_scope(
        &mut self,
        spec: crate::scoped_authority::ScopeGrantSpec,
    ) -> Result<Value, &'static str> {
        self.last_scope_violation = None;
        self.scope.set(spec)
    }
    pub fn revoke_scope(&mut self) -> Value {
        self.last_scope_violation = None;
        self.scope.revoke()
    }
    pub fn scope_state(&self) -> Value {
        self.scope.state_json()
    }
    pub fn last_scope_violation(&self) -> Option<&crate::scoped_authority::ScopeViolation> {
        self.last_scope_violation.as_ref()
    }
    pub fn take_scope_violation(&mut self) -> Option<crate::scoped_authority::ScopeViolation> {
        self.last_scope_violation.take()
    }
    pub fn clear_scope_violation(&mut self) {
        self.last_scope_violation = None;
    }
    pub fn set_mode(&mut self, mode: Mode) -> Result<Value, &'static str> {
        if self.records.values().any(|r| r.state != State::Finished) {
            return Err("modeling_pending");
        }
        self.mode = mode;
        Ok(json!({"status":"modeling_mode","mode":mode}))
    }
    pub fn stage(
        &mut self,
        owner: Token,
        call_id: String,
        batch: Batch,
        context: Context,
    ) -> Result<Value, &'static str> {
        self.stage_with_constraints(owner, call_id, batch, context, None)
    }
    pub fn stage_with_constraints(
        &mut self,
        owner: Token,
        call_id: String,
        batch: Batch,
        context: Context,
        constraints: Option<crate::modeling_constraints::ConstraintEnvelope>,
    ) -> Result<Value, &'static str> {
        self.last_scope_violation = None;
        context.validate()?;
        batch.validate(context.tolerance)?;
        if let Some(ref envelope) = constraints {
            envelope.validate(&batch, context.tolerance)?;
        }
        let scope_revision = match self.scope.check_stage(&batch, &context, self.mode) {
            Ok(rev) => rev,
            Err(violation) => {
                let code = violation.code;
                self.last_scope_violation = Some(*violation);
                return Err(code);
            }
        };
        if matches!(batch.steps[0].action, Action::Undo { .. })
            && (!self.undo_requested
                || self.last_undo_serial != Some(context.undo_top_serial)
                || context.undo_top_serial == 0)
        {
            return Err("undo_requires_explicit_request_and_latest_ai_record");
        }
        if self.records.len() >= 128 {
            return Err("modeling_history_budget");
        }
        if self.records.contains_key(&call_id) {
            return Err("modeling_call_replayed");
        }
        let document_settings_summary = if batch.steps.len() == 1 {
            crate::document_settings::approval_summary(&batch.steps[0].action, &context)?
        } else {
            None
        };
        self.serial += 1;
        let ticket = Ticket {
            owner,
            call_id: call_id.clone(),
            serial: self.serial,
        };
        // A return to a history step is always decided locally, Build mode included (#1258).
        let state = if self.mode == Mode::Build
            && !matches!(batch.steps[0].action, Action::UndoTo { .. })
        {
            State::Approved
        } else {
            State::Awaiting
        };
        let mut result = json!({"status":if state==State::Approved {"modeling_approved"}else{"modeling_review_required"},
            "ticket":ticket,"batch":batch,"constraints":constraints,"context":context,"mode":self.mode,"require_planar":self.require_planar,"scope_revision":scope_revision,
            "impact_targets":batch.targets()});
        if let Some(summary) = document_settings_summary {
            result["document_settings_summary"] = json!(summary);
        }
        self.records.insert(
            call_id.clone(),
            Record {
                ticket,
                batch,
                constraints,
                context,
                deadline: Instant::now() + self.review_lifetime.unwrap_or(REVIEW_LIFETIME),
                state,
                result: None,
                require_planar: self.require_planar,
                local_error_fingerprints: None,
                scope_revision,
            },
        );
        self.timeline_events
            .push(crate::receipt_timeline::ModelingTransition {
                call_id,
                state,
                confirmed: false,
                transition: if state == State::Approved {
                    "approved_build_mode"
                } else {
                    "staged"
                },
                code: None,
                object_ids: Vec::new(),
                undo_performed: false,
                undo_serial: None,
            });
        Ok(result)
    }
    fn checked(&mut self, ticket: &Ticket, current: &Context) -> Result<&mut Record, &'static str> {
        self.last_scope_violation = None;
        let stale = {
            let record = self
                .records
                .get_mut(&ticket.call_id)
                .ok_or("unknown_modeling_ticket")?;
            if &record.ticket != ticket {
                return Err("stale_modeling_ticket");
            }
            if record.state == State::Finished {
                if crate::modeling_cancel::is_cancelled_result(record.result.as_ref()) {
                    return Err("modeling_ticket_cancelled");
                }
                return Err("modeling_ticket_spent");
            }
            if Instant::now() > record.deadline
                || &record.context != current
                || current.validate().is_err()
            {
                record.state = State::Finished;
                record.result = Some(ToolResult {
                    call_id: ticket.call_id.clone(),
                    is_error: true,
                    output: json!({"code":"modeling_context_stale","applied":false}),
                });
                true
            } else {
                false
            }
        };
        if stale {
            self.timeline_events
                .push(crate::receipt_timeline::ModelingTransition {
                    call_id: ticket.call_id.clone(),
                    state: State::Finished,
                    confirmed: false,
                    transition: "stale_context",
                    code: Some("modeling_context_stale"),
                    object_ids: Vec::new(),
                    undo_performed: false,
                    undo_serial: None,
                });
            return Err("modeling_context_stale");
        }
        let record = self
            .records
            .get_mut(&ticket.call_id)
            .ok_or("unknown_modeling_ticket")?;
        if matches!(record.state, State::Awaiting | State::Approved)
            && let Err(violation) =
                self.scope
                    .check_bound(record.scope_revision, &record.batch, current, self.mode)
        {
            let code = violation.code;
            record.state = State::Finished;
            record.result = Some(ToolResult {
                call_id: ticket.call_id.clone(),
                is_error: true,
                output: violation.to_tool_output(),
            });
            self.timeline_events
                .push(crate::receipt_timeline::ModelingTransition {
                    call_id: ticket.call_id.clone(),
                    state: State::Finished,
                    confirmed: false,
                    transition: "scope_refused",
                    code: Some(code),
                    object_ids: Vec::new(),
                    undo_performed: false,
                    undo_serial: None,
                });
            self.last_scope_violation = Some(*violation);
            return Err(code);
        }
        Ok(record)
    }
    pub fn impact_report(
        &mut self,
        ticket: &Ticket,
        current: &Context,
        inspected_objects: Vec<crate::impact_report::InspectedObject>,
    ) -> Result<Value, &'static str> {
        let mode = self.mode;
        let record = self.checked(ticket, current)?;
        if record.state == State::Consumed {
            return Err("modeling_ticket_spent");
        }
        let requires_owner_decision = record.state == State::Awaiting;
        let report = crate::impact_report::build_report(
            &record.ticket,
            &record.batch,
            &record.context,
            mode,
            requires_owner_decision,
            inspected_objects,
        )?;
        Ok(json!({
            "status": "modeling_impact_report",
            "report": report,
        }))
    }
    pub fn decide(
        &mut self,
        ticket: &Ticket,
        current: &Context,
        allow: bool,
    ) -> Result<Value, &'static str> {
        self.decide_with_constraints(ticket, current, allow, None)
    }
    pub fn decide_with_constraints(
        &mut self,
        ticket: &Ticket,
        current: &Context,
        allow: bool,
        expected_constraints: Option<&Option<crate::modeling_constraints::ConstraintEnvelope>>,
    ) -> Result<Value, &'static str> {
        let record = self.checked(ticket, current)?;
        if let Some(expected) = expected_constraints
            && expected != &record.constraints
        {
            return Err("constraint_envelope_changed");
        }
        if record.state != State::Awaiting {
            return Err("modeling_decision_spent");
        }
        if allow {
            record.state = State::Approved;
        } else {
            record.state = State::Finished;
            record.result = Some(ToolResult {
                call_id: ticket.call_id.clone(),
                is_error: true,
                output: json!({"code":"modeling_rejected","applied":false}),
            });
        }
        self.timeline_events
            .push(crate::receipt_timeline::ModelingTransition {
                call_id: ticket.call_id.clone(),
                state: if allow {
                    State::Approved
                } else {
                    State::Finished
                },
                confirmed: false,
                transition: if allow { "approved" } else { "rejected" },
                code: if allow {
                    None
                } else {
                    Some("modeling_rejected")
                },
                object_ids: Vec::new(),
                undo_performed: false,
                undo_serial: None,
            });
        Ok(json!({"status":if allow{"modeling_approved"}else{"modeling_rejected"}}))
    }
    pub fn consume(&mut self, ticket: &Ticket, current: &Context) -> Result<Value, &'static str> {
        self.consume_with_constraints(ticket, current, None)
    }
    pub fn consume_with_constraints(
        &mut self,
        ticket: &Ticket,
        current: &Context,
        expected_constraints: Option<&Option<crate::modeling_constraints::ConstraintEnvelope>>,
    ) -> Result<Value, &'static str> {
        let reply = {
            let record = self.checked(ticket, current)?;
            if let Some(expected) = expected_constraints
                && expected != &record.constraints
            {
                return Err("constraint_envelope_changed");
            }
            if record.state != State::Approved {
                return Err("modeling_approval_required");
            }
            record.state = State::Consumed;
            json!({"status":"modeling_consumed","batch":record.batch,"constraints":record.constraints,"context":record.context,"ticket":record.ticket,"require_planar":record.require_planar})
        };
        self.timeline_events
            .push(crate::receipt_timeline::ModelingTransition {
                call_id: ticket.call_id.clone(),
                state: State::Consumed,
                confirmed: false,
                transition: "consumed",
                code: None,
                object_ids: Vec::new(),
                undo_performed: false,
                undo_serial: None,
            });
        Ok(reply)
    }
    pub fn cancel_pending(
        &mut self,
        conversation: u64,
        generation: u64,
        call_id: &str,
    ) -> Result<crate::modeling_cancel::CancelOutcome, &'static str> {
        let record = self
            .records
            .get_mut(call_id)
            .ok_or("unknown_modeling_ticket")?;
        if record.ticket.owner.conversation != conversation
            || record.ticket.owner.generation != generation
        {
            return Err("stale_modeling_ticket");
        }
        if record.state != State::Finished && Instant::now() > record.deadline {
            if record.state == State::Consumed {
                return Ok(crate::modeling_cancel::CancelOutcome::TooLateConsumed {
                    request_id: call_id.to_owned(),
                });
            }
            record.state = State::Finished;
            record.result = Some(ToolResult {
                call_id: call_id.into(),
                is_error: true,
                output: json!({"code":"modeling_expired","applied":false,"retry_safe":false}),
            });
            return Ok(crate::modeling_cancel::CancelOutcome::TooLateFinished {
                request_id: call_id.to_owned(),
                applied: Some(false),
                result_code: Some("modeling_expired".into()),
            });
        }
        match record.state {
            State::Awaiting | State::Approved => {
                record.state = State::Finished;
                record.result = Some(crate::modeling_cancel::cancelled_tool_result(call_id));
                self.timeline_events
                    .push(crate::receipt_timeline::ModelingTransition {
                        call_id: call_id.to_owned(),
                        state: State::Finished,
                        confirmed: false,
                        transition: "cancelled",
                        code: Some("modeling_cancelled"),
                        object_ids: Vec::new(),
                        undo_performed: false,
                        undo_serial: None,
                    });
                Ok(crate::modeling_cancel::CancelOutcome::Cancelled {
                    request_id: call_id.to_owned(),
                    already_cancelled: false,
                })
            }
            State::Consumed => Ok(crate::modeling_cancel::CancelOutcome::TooLateConsumed {
                request_id: call_id.to_owned(),
            }),
            State::Finished => {
                if crate::modeling_cancel::is_cancelled_result(record.result.as_ref()) {
                    Ok(crate::modeling_cancel::CancelOutcome::Cancelled {
                        request_id: call_id.to_owned(),
                        already_cancelled: true,
                    })
                } else {
                    let applied = record
                        .result
                        .as_ref()
                        .and_then(|r| r.output.get("applied").and_then(Value::as_bool));
                    let result_code = record
                        .result
                        .as_ref()
                        .and_then(|r| r.output["code"].as_str())
                        .map(str::to_owned);
                    Ok(crate::modeling_cancel::CancelOutcome::TooLateFinished {
                        request_id: call_id.to_owned(),
                        applied,
                        result_code,
                    })
                }
            }
        }
    }
    pub fn publication(
        &mut self,
        ticket: &Ticket,
        output: Value,
        is_error: bool,
    ) -> Result<Value, &'static str> {
        let r = self
            .records
            .get_mut(&ticket.call_id)
            .ok_or("unknown_modeling_ticket")?;
        if &r.ticket != ticket || r.state != State::Consumed {
            return Err("modeling_publication_spent");
        }
        check_receipt_budget(&output)?;
        let mut constraint_report = None;
        if !is_error {
            r.batch.check_output(&output, r.context.tolerance)?;
            if r.batch.steps.len() == 1
                && matches!(r.batch.steps[0].action, Action::DocumentSettings { .. })
            {
                crate::document_settings::check_receipt(
                    &r.batch.steps[0].id,
                    &r.batch.steps[0].action,
                    &output,
                    &r.context,
                )?;
            }
            if r.require_planar {
                check_planar_output(&output)?;
            }
            let objects = output["objects"]
                .as_array()
                .ok_or("modeling_receipt_invalid")?;
            let expected_steps = expected_output_steps(&r.batch.steps, objects)?;
            if output["applied"] != true {
                return Err("modeling_receipt_invalid");
            }
            for (fact, step) in objects.iter().zip(&expected_steps) {
                if fact["step"] != step.id
                    || !fact["object_id"].as_str().is_some_and(catalog::uuid)
                    || fact["valid"] != true
                    || fact["bounds"].as_array().is_none_or(|a| a.len() != 2)
                {
                    return Err("modeling_receipt_invalid");
                }
                if !step.action.attributes_verified(fact) {
                    return Err("modeling_attributes_unverified");
                }
                if let Some(target) = &step.replace
                    && fact["object_id"] != *target
                {
                    return Err("modeling_receipt_invalid");
                }
            }
            if let Some(ref envelope) = r.constraints {
                constraint_report =
                    Some(envelope.evaluate(&r.batch, &output, r.context.tolerance)?);
            }
            for (fact, step) in objects.iter().zip(&expected_steps) {
                if matches!(
                    step.action,
                    Action::Box { .. }
                        | Action::Sphere { .. }
                        | Action::Cylinder { .. }
                        | Action::Cone { .. }
                        | Action::Boolean { .. }
                        | Action::Bevel { .. }
                        | Action::Thickness { .. }
                        | Action::Extrude { solid: true, .. }
                        | Action::Pipe { cap: true, .. }
                        | Action::Revolve { solid: true, .. }
                ) && (fact["solid"] != true
                    || fact["airtight"] != true
                    || fact["volume"]
                        .as_f64()
                        .is_none_or(|v| !v.is_finite() || v <= 0.))
                {
                    return Err("modeling_solid_unverified");
                }
            }
        } else {
            let validated = crate::step_feedback::validate_error_receipt(&r.batch, output)?;
            r.state = State::Finished;
            r.local_error_fingerprints = Some((
                validated.local_before_fingerprint,
                validated.local_after_fingerprint,
            ));
            r.result = Some(ToolResult {
                call_id: ticket.call_id.clone(),
                output: validated.output,
                is_error: true,
            });
            self.timeline_events
                .push(crate::receipt_timeline::ModelingTransition {
                    call_id: ticket.call_id.clone(),
                    state: State::Finished,
                    confirmed: false,
                    transition: "publication_failed",
                    code: Some("modeling_publication_failed"),
                    object_ids: Vec::new(),
                    undo_performed: false,
                    undo_serial: None,
                });
            return Ok(json!({
                "status": "modeling_recorded",
                "phase": validated.phase,
                "rollback_state": validated.rollback_state,
                "step_report": validated.step_report,
            }));
        }
        let confirmed = !is_error && output["applied"] == true;
        let undo_performed = confirmed && output["undo_performed"] == true;
        let undo_serial = if confirmed {
            output["undo_serial"].as_u64()
        } else {
            None
        };
        let mut object_ids = Vec::new();
        if confirmed
            && !undo_performed
            && let Some(objects) = output["objects"].as_array()
        {
            for fact in objects {
                if let Some(id) = fact["object_id"].as_str().filter(|id| catalog::uuid(id)) {
                    object_ids.push(id.to_ascii_lowercase());
                }
            }
        }
        if !is_error {
            self.last_undo_serial = if output["undo_performed"] == true {
                None
            } else {
                output["undo_serial"].as_u64()
            };
        }
        r.state = State::Finished;
        r.result = Some(ToolResult {
            call_id: ticket.call_id.clone(),
            output,
            is_error,
        });
        self.timeline_events
            .push(crate::receipt_timeline::ModelingTransition {
                call_id: ticket.call_id.clone(),
                state: State::Finished,
                confirmed,
                transition: if confirmed {
                    "publisher_confirmed"
                } else {
                    "publication_failed"
                },
                code: if confirmed {
                    None
                } else {
                    Some("modeling_publication_failed")
                },
                object_ids,
                undo_performed,
                undo_serial,
            });
        if let Some(report) = constraint_report {
            Ok(json!({"status":"modeling_recorded","constraints":report}))
        } else {
            Ok(json!({"status":"modeling_recorded"}))
        }
    }
    pub fn result(&self, ticket: &Ticket) -> Result<ToolResult, &'static str> {
        let r = self
            .records
            .get(&ticket.call_id)
            .ok_or("unknown_modeling_ticket")?;
        if &r.ticket != ticket {
            return Err("stale_modeling_ticket");
        }
        r.result.clone().ok_or("modeling_result_pending")
    }
    pub fn check_result(&self, owner: &Token, result: &ToolResult) -> Result<(), &'static str> {
        let r = self
            .records
            .get(&result.call_id)
            .ok_or("modeling_result_missing")?;
        if &r.ticket.owner != owner {
            return Err("stale_modeling_ticket");
        }
        let canonical = r.result.as_ref().ok_or("modeling_result_pending")?;
        if canonical.output != result.output || canonical.is_error != result.is_error {
            return Err("modeling_result_mismatch");
        }
        Ok(())
    }
    pub fn local_error_fingerprints(
        &self,
        ticket: &Ticket,
    ) -> Option<(Option<&str>, Option<&str>)> {
        let r = self.records.get(&ticket.call_id)?;
        if &r.ticket != ticket {
            return None;
        }
        r.local_error_fingerprints
            .as_ref()
            .map(|(before, after)| (before.as_deref(), after.as_deref()))
    }
    pub(crate) fn has_in_flight(&self) -> bool {
        self.records.values().any(|r| r.state != State::Finished)
    }
    pub(crate) fn consumed_count(&self) -> usize {
        self.records
            .values()
            .filter(|r| r.state == State::Consumed)
            .count()
    }
    pub(crate) fn live_ticket_counts(&self) -> (usize, usize) {
        let now = Instant::now();
        let mut approvals = 0usize;
        let mut tickets = 0usize;
        for r in self.records.values() {
            if r.state == State::Finished || now > r.deadline {
                continue;
            }
            tickets += 1;
            if matches!(r.state, State::Approved | State::Consumed) {
                approvals += 1;
            }
        }
        (approvals, tickets)
    }
    /// The Undo serials a finished batch took back, newest first: the top one for `undo`, one
    /// per crossed record for `undo_to`.
    pub(crate) fn undone_serials_for(&self, call_id: &str) -> Vec<u64> {
        self.records
            .get(call_id)
            .map(Self::undone_serials)
            .unwrap_or_default()
    }
    fn undone_serials(r: &Record) -> Vec<u64> {
        let Some(result) = &r.result else {
            return Vec::new();
        };
        if result.is_error || result.output["undo_performed"] != true {
            return Vec::new();
        }
        let count = match r.batch.steps.first().map(|s| &s.action) {
            Some(Action::UndoTo { .. }) => result.output["records"].as_array().map_or(0, Vec::len),
            _ => 1,
        };
        let top = r.context.undo_top_serial;
        (0..count as u64)
            .map_while(|i| top.checked_sub(i))
            .collect()
    }
    pub(crate) fn in_flight_call_ids(&self) -> Vec<String> {
        let mut active: Vec<_> = self
            .records
            .values()
            .filter(|r| r.state != State::Finished)
            .collect();
        active.sort_by_key(|r| r.ticket.serial);
        active
            .into_iter()
            .map(|r| r.ticket.call_id.clone())
            .collect()
    }
    pub(crate) fn drain_timeline_events(
        &mut self,
    ) -> Vec<crate::receipt_timeline::ModelingTransition> {
        std::mem::take(&mut self.timeline_events)
    }
    pub(crate) fn capsule_snapshot(&self) -> ModelingCapsuleSnapshot {
        let mut records: Vec<_> = self.records.values().collect();
        records.sort_by_key(|r| r.ticket.serial);
        let latest_context = records.last().map(|r| &r.context);
        let mut committed_objects = Vec::new();
        let mut receipts = Vec::new();
        let mut pending_review_call_ids = Vec::new();
        let mut undone_serials = Vec::new();
        let mut latest_undo_serial: Option<u64> = None;
        let mut any_mutation = false;
        for record in records {
            if record.state != State::Finished {
                pending_review_call_ids.push(record.ticket.call_id.clone());
                continue;
            }
            let Some(result) = &record.result else {
                continue;
            };
            let undo_performed = !result.is_error && result.output["undo_performed"] == true;
            let applied = !result.is_error && result.output["applied"] == true;
            let undo_serial = result.output["undo_serial"].as_u64();
            if applied && !undo_performed {
                any_mutation = true;
                latest_undo_serial = undo_serial;
            } else if undo_performed {
                any_mutation = true;
                // Do not retain the popped serial after Undo; use a new post-Undo serial only if provided.
                latest_undo_serial = undo_serial;
            }
            let mut object_ids = Vec::new();
            if applied
                && !undo_performed
                && let Some(objects) = result.output["objects"].as_array()
            {
                for fact in objects {
                    if let Some(id) = fact["object_id"]
                        .as_str()
                        .filter(|id| catalog::uuid(id))
                        .map(str::to_ascii_lowercase)
                    {
                        if !object_ids.contains(&id) {
                            object_ids.push(id.clone());
                        }
                        committed_objects.push(crate::resume_capsule::CommittedObject {
                            object_id: id,
                            call_id: record.ticket.call_id.clone(),
                            step_id: fact["step"].as_str().map(str::to_owned),
                            operation: "narwhal_model".into(),
                            undo_serial,
                        });
                    }
                }
            } else if undo_performed {
                let undone = Self::undone_serials(record);
                committed_objects
                    .retain(|obj| obj.undo_serial.is_none_or(|s| !undone.contains(&s)));
                undone_serials.extend(undone);
            }
            receipts.push(crate::resume_capsule::ReceiptProvenance {
                call_id: record.ticket.call_id.clone(),
                tool: "narwhal_model".into(),
                source: crate::resume_capsule::ReceiptSource::ModelingPublication,
                applied,
                undo_performed,
                undo_serial,
                object_ids,
                confirmed: applied || undo_performed,
            });
        }
        ModelingCapsuleSnapshot {
            // Do not mix a pre-publication staged fingerprint with a post-publication undo serial.
            latest_fingerprint: if any_mutation {
                None
            } else {
                latest_context.map(|c| c.fingerprint.clone())
            },
            latest_units: latest_context.map(|c| c.units.clone()),
            latest_undo_serial,
            committed_objects,
            receipts,
            pending_review_call_ids,
            undone_serials,
        }
    }
}
pub(crate) struct ModelingCapsuleSnapshot {
    pub latest_fingerprint: Option<String>,
    pub latest_units: Option<String>,
    pub latest_undo_serial: Option<u64>,
    pub committed_objects: Vec<crate::resume_capsule::CommittedObject>,
    pub receipts: Vec<crate::resume_capsule::ReceiptProvenance>,
    pub pending_review_call_ids: Vec<String>,
    pub undone_serials: Vec<u64>,
}
pub fn check_planar_output(output: &Value) -> Result<(), &'static str> {
    let objects = output["objects"]
        .as_array()
        .ok_or("modeling_receipt_invalid")?;
    if objects
        .iter()
        .any(|o| o["solid"] == true || (o["planar"] != true && o["type"] != "Point"))
    {
        return Err("request_requires_planar_2d_geometry_not_relief_solids");
    }
    if objects
        .iter()
        .any(|o| o["closed"] == true && o["profile_usable_for_solid"] != true)
    {
        return Err("modeling_planar_profile_unverified");
    }
    Ok(())
}

/// Every tool the MCP server advertises in the reviewed modeling scope, beyond the reads
/// (`catalog::READS` and `narwhal.capabilities`), with its catalog description. The
/// server's `tools/list` is built from it, the external capability manifest lists exactly
/// it, and a host serving that scope must admit each one, answering it or refusing it by
/// name; a tool it does not admit closes the session.
pub const MCP_MODELING_TOOL_TABLE: [(&str, &str); 37] = [
    (
        "narwhal.capture_view",
        "Request one small JPEG snapshot of the active viewport. Every request needs separate one-use LOCAL image-sharing consent, even with chat Build enabled. No desktop, other panes, paths or URLs. Poll capture_view_result with the original request_id; never replay. A display image does not verify geometry validity.",
    ),
    (
        "narwhal.capture_view_result",
        "Poll the native canonical viewport-image outcome for an existing request_id. Pending or timeout is not image consent; never infer approval or geometry validity from a display image.",
    ),
    (
        "narwhal.export",
        "Request export of explicit UUIDs to STEP or 3dm. Every request needs a LOCAL new-destination file-picker choice, even with chat Build enabled. No paths or overwrites accepted. Poll export_result after staging; never retry a write after timeout.",
    ),
    (
        "narwhal.export_result",
        "Poll the native canonical export outcome for an existing request_id. A pending state or timeout is not export success; no destination path is disclosed.",
    ),
    (
        "narwhal.save",
        "Save the active document to its current file path after per-call local confirmation. Refused by name for an untitled document. No paths, filenames, directories, or URLs are accepted; canceling applies nothing. Poll file_action_result with the original request_id.",
    ),
    (
        "narwhal.save_as",
        "Save the active document to a destination chosen locally by the user via the file picker on every call. No paths, filenames, directories, or URLs are accepted; canceling applies nothing. Poll file_action_result with the original request_id.",
    ),
    (
        "narwhal.open",
        "Open a document chosen locally by the user via the file picker on every call. If the current document has unsaved changes, the application's normal unsaved-changes prompt runs first and never discards edits silently. No paths, filenames, directories, or URLs are accepted; canceling applies nothing. Poll file_action_result with the original request_id.",
    ),
    (
        "narwhal.import",
        "Import geometry from a file chosen locally by the user via the file picker on every call into the active document. No paths, filenames, directories, or URLs are accepted; canceling applies nothing. Poll file_action_result with the original request_id.",
    ),
    (
        "narwhal.file_action_result",
        "Poll the native canonical save/save_as/open/import outcome for an existing request_id. Bounded and redacted; never discloses filesystem paths.",
    ),
    (
        "narwhal.curve_samples",
        "Read bounded actual curve points/tangents/curvature and control-point count over a normalized parameter interval. No geometry change; not a Rebuild command.",
    ),
    (
        "narwhal.compare_curves",
        "Compare two curves using bidirectional sampled point-to-exact-curve distances. Approximate sampled maximum, NOT a certified global tolerance. No geometry change.",
    ),
    (
        "narwhal.surface_net_variation",
        "OURS: Author a reviewable untrimmed NURBS surface control-net variation draft (<=8x8, degree 1-3) from explicit homogeneous control points [x*w,y*w,z*w,w], full knot vectors, bounded Cartesian deltas, and preserve_boundary. Draft-only: never modifies the document, alters mesh vertices, or claims G2 continuity, airtightness, or automatic aesthetic improvement. Separate normal narwhal.model review/build is required to publish.",
    ),
    (
        "narwhal.reconcile_resume",
        "Read-only reconciliation report comparing a stale resume capsule's retained object IDs and historical receipts against explicitly authorized current reads. Never bypasses resume refusal or carries authority.",
    ),
    (
        "narwhal.compare_candidates",
        "Compare two strictly validated modeling batches without executing, staging, or approving either. Returns per-step field changes, references, and published/replaced UUID sets. Syntactic equality never claims geometric equivalence.",
    ),
    (
        "narwhal.curve_detail_page",
        "Read a bounded page of homogeneous control points or openNURBS knots (omitting two superfluous end knots) for an existing curve, including curves above the 64-point single-shot inspection cap. Subsequent pages require the matching per-object revision_token. Read-only; zero Undo entries.",
    ),
    (
        "narwhal.surface_samples",
        "Read bounded exact surface points, raw partial derivatives dP/du and dP/dv, separately normalized unit U/V tangents, and oriented unit normals at up to 32 normalized (u,v) pairs on a single untrimmed exact surface. No geometry change.",
    ),
    (
        "narwhal.section_curve_family",
        "Compile 2..8 section curves specified by explicit homogeneous control rows, shared degree and openNURBS knot vector, plus section translations into a draft narwhal.model Batch. Draft only: never approves, stages or publishes.",
    ),
    (
        "narwhal.loft_input_report",
        "Read-only loft preparation report for 2..16 explicit curve UUIDs in owner-specified order with endpoints, closure, degree, and bounded sample orientation evidence. Never auto-reverses, reorders, moves seams, or runs a loft.",
    ),
    (
        "narwhal.rail_pipe_design",
        "Compile a draft rail-and-pipe modeling packet from an explicit cubic NURBS or Hermite endpoint/handle rail with constant radius and explicit cap intent. Draft-only: no geometry change, no approval or ticket granted.",
    ),
    (
        "narwhal.frame",
        "Select and frame explicit existing UUIDs together in the active viewport. Selection/view side effects only, no document mutation. Hidden or unavailable display targets are refused.",
    ),
    (
        "narwhal.view",
        "Set the active viewport to a standard view, existing named view, projection (perspective or parallel), or display mode. Changes viewport state only; never mutates document geometry or Undo. Unknown named views or display modes are refused by name.",
    ),
    (
        "narwhal.select",
        "Set, add to, or remove from the whole-object selection using explicit UUIDs without moving the camera or mutating document geometry. Never uses display names or expands groups. Requires expected_selection_ids as a non-authoritative locally read ordered selection snapshot guard.",
    ),
    (
        "narwhal.show_panel",
        "Bring an existing panel or tab forward by known panel_id and optional tab_id. View-only: no layout rearranging, no viewport splitting, zero Undo records, and no document revision change. Unknown panel or tab IDs are refused.",
    ),
    (
        "narwhal.measure",
        "Measure exact shape distance between two analytic solid/surface UUIDs in document units; never proxy meshes. Touching does not establish a unified solid.",
    ),
    (
        "narwhal.clearance_report",
        "Measure exact minimum distances for up to 16 distinct object UUID pairs against a clearance threshold in document units; never proxy meshes. Zero denotes touching/overlapping, never a unified solid.",
    ),
    (
        "narwhal.model",
        "Stage a typed exact-CAD batch for local human review. Returns pending; never authorizes itself. Unique request_id is mandatory; retries must poll model_result, never replay mutations.",
    ),
    (
        "narwhal.revolved_profile_design",
        "Compile explicit dimensioned cubic meridian into an exact reviewed revolution with preserved source derivation. Poll model_result with original request_id; never infer solid validity.",
    ),
    (
        "narwhal.model_result",
        "Poll the canonical pending/final result by request_id. Errors include rollback/unknown outcomes; never infer completion from timeout.",
    ),
    (
        "narwhal.model_cancel",
        "Cancel this MCP session's pending local modeling review by request_id before it is consumed. Returns cancelled when stopped before publication, or too_late/poll_result if already consumed or finished; never interrupts kernel execution or rolls back applied changes.",
    ),
    (
        "narwhal.negative_space_design",
        "Compile 1-8 explicit world-Z cylindrical cutters in an existing analytic solid into a reviewable exact Boolean Difference batch staged for local human approval. Poll narwhal.model_result with the original request_id; never replay mutations.",
    ),
    (
        "narwhal.inspect",
        "Measure current exact geometry by UUID: bounds, closure, planarity, solid/airtightness and volume.",
    ),
    (
        "narwhal.receipt_timeline",
        "Read the bounded last-32-event native lifecycle receipt timeline for the current conversation, separating staged/reviewed/unconfirmed intent from publisher-confirmed effects and historical export outcomes. Read-only; no paths, images, or live authority.",
    ),
    (
        "narwhal.pinned_read",
        "Open, page through, or close a bounded session-local object-context read pin over at most 64 explicit UUIDs with document-equality checks and stale-pin refusal.",
    ),
    (
        "narwhal.recipe_lineage",
        "Read a bounded, redacted exact recipe lineage summary by UUID: known kind tree, operation nesting, normalized transform annotation and current exactness status. Explanatory provenance only, not proof of replayability.",
    ),
    (
        "narwhal.draft",
        "Create, fork, compare-and-swap update, inspect, list, or discard session-owned immutable-revision modeling batch drafts (up to 8 drafts, 48 KiB each). Never stages, approves, or mutates document geometry; submit the retrieved Batch explicitly to narwhal.model.",
    ),
    (
        "narwhal.parameter_template",
        "Author or update a question-bearing draft modeling template with up to 16 typed numeric or explicit enum-choice slots bound to allowlisted Action fields. Explicit document units only; never guesses defaults or carries approval/execution authority.",
    ),
    (
        "narwhal.parameter_answers",
        "Bind explicit typed user answers to a draft parameter template at its current template_revision and explicit document units. Produces an ordinary Batch only when all required slots are answered; never approves or executes modeling.",
    ),
];

/// The names of [`MCP_MODELING_TOOL_TABLE`] (#1597: one table, so the server's catalog,
/// the capabilities manifest and a host's admission can never disagree).
pub fn mcp_modeling_tools() -> impl Iterator<Item = &'static str> {
    MCP_MODELING_TOOL_TABLE.iter().map(|(name, _)| *name)
}

/// Every tool the MCP server advertises in a scope, in its order: the reads, the
/// capability manifest, then (modeling scope) [`MCP_MODELING_TOOL_TABLE`].
pub fn mcp_tool_names(modeling: bool) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = crate::catalog::READS.iter().map(|(n, _, _)| *n).collect();
    names.push(crate::capability_manifest::MCP_TOOL_NAME);
    if modeling {
        names.extend(mcp_modeling_tools());
    }
    names
}

pub fn mcp_schema(name: &str) -> Value {
    if name == "narwhal.revolved_profile_design" {
        return crate::revolved_profile_design::mcp_schema();
    }
    match name {
        "narwhal.capabilities" => crate::capability_manifest::schema(),
        "narwhal.capture_view" => crate::visual::mcp_schema(false),
        "narwhal.capture_view_result" => crate::visual::mcp_schema(true),
        "narwhal.export" => crate::export_action::mcp_schema(false),
        "narwhal.export_result" => crate::export_action::mcp_schema(true),
        "narwhal.save" | "narwhal.save_as" | "narwhal.open" | "narwhal.import" => {
            crate::file_action::mcp_schema(false)
        }
        "narwhal.file_action_result" => crate::file_action::mcp_schema(true),
        "narwhal.curve_samples" => crate::curve_inspection::samples_schema(),
        "narwhal.compare_curves" => crate::curve_inspection::compare_schema(),
        "narwhal.pinned_read" => crate::pinned_reads::schema(),
        "narwhal.recipe_lineage" => crate::recipe_lineage::schema(),
        "narwhal.surface_net_variation" => crate::surface_net_variation::schema(),
        "narwhal.reconcile_resume" => crate::resume_reconciliation::tool_schema(),
        "narwhal.draft" => crate::candidate_workspace::mcp_schema(),
        "narwhal.parameter_template" => crate::clarified_parameters::mcp_template_schema(),
        "narwhal.parameter_answers" => crate::clarified_parameters::mcp_answers_schema(),
        "narwhal.compare_candidates" => crate::candidate_diff::schema(),
        "narwhal.curve_detail_page" => crate::curve_inspection::detail_page_schema(),
        "narwhal.surface_samples" => crate::surface_inspection::samples_schema(),
        "narwhal.section_curve_family" => crate::section_curve_family::schema(),
        "narwhal.loft_input_report" => crate::loft_input_report::schema(),
        "narwhal.rail_pipe_design" => crate::rail_pipe_design::schema(),
        "narwhal.frame" => crate::catalog::frame_schema(),
        "narwhal.view" => crate::ai_view::schema(),
        "narwhal.select" => crate::ai_selection::schema(),
        "narwhal.ui_state" => crate::ui_state::ui_state_schema(),
        "narwhal.show_panel" => crate::ui_state::show_panel_schema(),
        "narwhal.measure" => crate::catalog::measurement_schema(),
        "narwhal.clearance_report" => crate::clearance_report::schema(),
        "narwhal.model" => obj(
            json!({
                "request_id":{"type":"string","maxLength":96},
                "batch":schema(),
                "constraints":{"anyOf":[crate::modeling_constraints::schema(),{"type":"null"}]}
            }),
            vec!["request_id", "batch"],
        ),
        "narwhal.model_result" => obj(
            json!({"request_id":{"type":"string","maxLength":96}}),
            vec!["request_id"],
        ),
        "narwhal.receipt_timeline" => crate::receipt_timeline::schema(),
        "narwhal.model_cancel" => crate::catalog::modeling_cancel_schema(),
        "narwhal.negative_space_design" => crate::negative_space_design::mcp_schema(),
        "narwhal.context_pack" => crate::catalog::schema("narwhal.context_pack"),
        _ => crate::catalog::schema("narwhal.object_summary"),
    }
}
/// Longest object name one `attributes` step may set.
pub const ATTRIBUTE_NAME_MAX_BYTES: usize = 96;
/// Whether `code` names the size limit an `attributes` step is over.
pub fn is_attribute_limit_refusal(code: &str) -> bool {
    matches!(
        code,
        "attributes_name_over_96_bytes"
            | "user_text_over_16_keys"
            | "user_text_keys_differ_only_by_case"
            | "invalid_user_text_key_1_to_64_bytes"
            | "user_text_value_over_1024_bytes"
    )
}

/// Bounds of the attribute user text one `attributes` step may set or remove.
pub const USER_TEXT_MAX_KEYS: usize = 16;
pub const USER_TEXT_MAX_KEY_BYTES: usize = 64;
pub const USER_TEXT_MAX_VALUE_BYTES: usize = 1024;

fn user_text_limits(edits: &BTreeMap<String, Option<String>>) -> Result<(), &'static str> {
    if edits.len() > USER_TEXT_MAX_KEYS {
        return Err("user_text_over_16_keys");
    }
    let mut folded = HashSet::with_capacity(edits.len());
    for (k, v) in edits {
        if !folded.insert(k.to_lowercase()) {
            return Err("user_text_keys_differ_only_by_case");
        }
        if k.is_empty() || k.len() > USER_TEXT_MAX_KEY_BYTES || k.chars().any(char::is_control) {
            return Err("invalid_user_text_key_1_to_64_bytes");
        }
        if let Some(v) = v {
            if v.len() > USER_TEXT_MAX_VALUE_BYTES {
                return Err("user_text_value_over_1024_bytes");
            }
            if v.contains('\0') {
                return Err("invalid_user_text_value");
            }
        }
    }
    Ok(())
}

pub fn validate_mcp(name: &str, args: &serde_json::Map<String, Value>) -> Result<(), &'static str> {
    if name == "narwhal.revolved_profile_design" {
        return crate::revolved_profile_design::validate_mcp(args);
    }
    if name == "narwhal.receipt_timeline" {
        return crate::receipt_timeline::validate_arguments(args);
    }
    if name == "narwhal.capabilities" {
        return crate::capability_manifest::validate_args(args);
    }
    if matches!(name, "narwhal.capture_view" | "narwhal.capture_view_result") {
        return crate::visual::validate_mcp(args);
    }
    if matches!(name, "narwhal.export" | "narwhal.export_result") {
        return crate::export_action::validate_mcp(args, name == "narwhal.export_result");
    }
    if matches!(
        name,
        "narwhal.save"
            | "narwhal.save_as"
            | "narwhal.open"
            | "narwhal.import"
            | "narwhal.file_action_result"
    ) {
        return crate::file_action::validate_mcp(args, name == "narwhal.file_action_result");
    }
    if name == "narwhal.curve_samples" {
        return crate::curve_inspection::validate_samples(args);
    }
    if name == "narwhal.compare_curves" {
        return crate::curve_inspection::validate_compare(args);
    }
    if name == "narwhal.pinned_read" {
        return crate::pinned_reads::validate_tool_args(args);
    }
    if name == "narwhal.recipe_lineage" {
        return crate::recipe_lineage::validate_arguments(args);
    }
    if name == "narwhal.surface_net_variation" {
        return crate::surface_net_variation::validate(args);
    }
    if name == "narwhal.reconcile_resume" {
        return crate::resume_reconciliation::validate_tool_arguments(args);
    }
    if name == "narwhal.draft" {
        return crate::candidate_workspace::validate_mcp(args);
    }
    if matches!(
        name,
        "narwhal.parameter_template" | "narwhal.parameter_answers"
    ) {
        return crate::clarified_parameters::validate_mcp(name, args);
    }
    if name == "narwhal.compare_candidates" {
        return crate::candidate_diff::validate_args(args);
    }
    if name == "narwhal.curve_detail_page" {
        return crate::curve_inspection::validate_detail_page(args);
    }
    if name == "narwhal.surface_samples" {
        return crate::surface_inspection::validate_samples(args);
    }
    if name == "narwhal.section_curve_family" {
        return crate::section_curve_family::validate_args(args);
    }
    if name == "narwhal.loft_input_report" {
        return crate::loft_input_report::validate_args(args);
    }
    if name == "narwhal.rail_pipe_design" {
        return crate::rail_pipe_design::validate(args);
    }
    if name == "narwhal.frame" {
        return crate::catalog::validate_frame(args);
    }
    if name == crate::ai_view::MCP_TOOL_NAME {
        return crate::ai_view::validate_args(args);
    }
    if name == "narwhal.select" {
        return crate::ai_selection::validate_args(args);
    }
    if name == "narwhal.ui_state" {
        return crate::ui_state::validate_ui_state_args(args);
    }
    if name == "narwhal.show_panel" {
        return crate::ui_state::validate_show_panel_args(args);
    }
    if name == "narwhal.measure" {
        return crate::catalog::validate_measurement(args);
    }
    if name == "narwhal.clearance_report" {
        return crate::clearance_report::validate(args).map(|_| ());
    }
    if name == "narwhal.inspect" {
        return crate::catalog::validate_read("narwhal.object_summary", args);
    }
    if name == "narwhal.model_cancel" {
        return crate::modeling_cancel::validate_mcp(args);
    }
    if name == crate::negative_space_design::MCP_TOOL_NAME {
        return crate::negative_space_design::validate_mcp(args);
    }
    if name == "narwhal.context_pack" {
        return crate::catalog::validate_read("narwhal.context_pack", args);
    }
    if !matches!(name, "narwhal.model" | "narwhal.model_result") {
        return Err("tool_not_allowed");
    }
    let id = args
        .get("request_id")
        .and_then(Value::as_str)
        .ok_or("invalid_arguments")?;
    if id.is_empty()
        || id.len() > 96
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return Err("invalid_arguments");
    }
    if name == "narwhal.model_result" {
        return if args.len() == 1 {
            Ok(())
        } else {
            Err("invalid_arguments")
        };
    }
    let allowed_len = if args.contains_key("constraints") {
        3
    } else {
        2
    };
    if args.len() != allowed_len || !args.contains_key("batch") {
        return Err("invalid_arguments");
    }
    let batch: Batch =
        serde_json::from_value(args["batch"].clone()).map_err(|_| "invalid_modeling_batch")?;
    batch.validate(0.)?;
    if let Some(raw_constraints) = args.get("constraints")
        && !raw_constraints.is_null()
    {
        let envelope: crate::modeling_constraints::ConstraintEnvelope =
            serde_json::from_value(raw_constraints.clone())
                .map_err(|_| "invalid_constraint_spec")?;
        envelope.validate(&batch, 1e-6)?;
    }
    Ok(())
}
fn obj(properties: Value, required: Vec<&str>) -> Value {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}
pub fn schema() -> Value {
    let point = json!({"type":"array","items":{"type":"number","minimum":-1e6,"maximum":1e6},"minItems":3,"maxItems":3});
    let length = json!({"type":"number","exclusiveMinimum":0,"maximum":1e6});
    let reference = json!({"type":"string","maxLength":48,"description":"Earlier step ID in this batch or an existing object UUID from tool results."});
    let mut variants = vec![];
    for (op, fields) in [
        ("undo", json!({})),
        (
            "undo_to",
            json!({"step_id":{"type":"integer","minimum":1,"description":"A step_id from the current narwhal_history read."}}),
        ),
        ("point", json!({"point":point})),
        ("circle", json!({"center":point,"radius":length})),
        (
            "curve",
            json!({"points":{"type":"array","items":point,"minItems":4,"maxItems":256},"closed":{"type":"boolean"}}),
        ),
        ("box", json!({"origin":point,"size":point})),
        ("sphere", json!({"center":point,"radius":length})),
        (
            "cylinder",
            json!({"center":point,"radius":length,"height":length}),
        ),
        (
            "cone",
            json!({"center":point,"radius":length,"height":length}),
        ),
        (
            "transform",
            json!({"source":reference,"translation":point,"scale":point,"center":point,"rotation_degrees":{"type":"number"},"axis":point}),
        ),
        (
            "mirror",
            json!({"source":reference,"origin":point,"normal":point}),
        ),
        (
            "array",
            json!({
                "source":reference,
                "kind":{"type":"string","enum":["linear","polar"]},
                "count":{"type":"integer","minimum":crate::mirror_array::MIN_ARRAY_COUNT,"maximum":crate::mirror_array::MAX_ARRAY_COUNT},
                "offset":{"anyOf":[point,{"type":"null"}]},
                "axis_origin":{"anyOf":[point,{"type":"null"}]},
                "axis_direction":{"anyOf":[point,{"type":"null"}]},
                "angle_degrees":{"type":["number","null"]}
            }),
        ),
        (
            "extrude",
            json!({"source":reference,"distance":{"type":"number"},"direction":point,"solid":{"type":"boolean"}}),
        ),
        (
            "pipe",
            json!({"source":reference,"radius":length,"cap":{"type":"boolean"}}),
        ),
        (
            "revolve",
            json!({"source":reference,"axis_start":point,"axis_end":point,
                "start_degrees":{"type":"number","minimum":-360,"maximum":360},
                "end_degrees":{"type":"number","minimum":-360,"maximum":720},
                "solid":{"type":"boolean"}}),
        ),
        (
            "boolean",
            json!({"left":reference,"right":reference,"kind":{"enum":["union","difference","intersection"]}}),
        ),
        (
            "loft",
            json!({"sections":{"type":"array","items":reference,"minItems":2,"maxItems":16}}),
        ),
        (
            "join",
            json!({"sources":{"type":"array","items":reference,"minItems":2,"maxItems":16}}),
        ),
        ("cap", json!({"source":reference})),
        (
            "bevel",
            json!({
                "source": reference,
                "size": length,
                "chamfer": {"type": "boolean"},
                "edges": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_BEVEL_EDGES,
                    "uniqueItems": true,
                    "description": "Optional 1..=256 revision-pinned edge references on an existing source UUID. Omit to bevel all sharp edges; never pass an empty array or null.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "edge_index": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 2147483647,
                                "description": "1-based OCCT edge index from exact source inspection."
                            },
                            "source_revision": {
                                "type": "string",
                                "minLength": 1,
                                "maxLength": 256,
                                "pattern": "^[A-Za-z0-9_:-]+$",
                                "description": "Exact revision_token of the source object at inspection time."
                            }
                        },
                        "required": ["edge_index", "source_revision"],
                        "additionalProperties": false
                    }
                }
            }),
        ),
        ("thickness", json!({"source":reference,"distance":length})),
        ("outline", json!({"source":reference})),
        (
            "offset_curve",
            json!({"source":reference,"distance":{"type":"number"},"plane_normal":point}),
        ),
        (
            "split_curve",
            json!({
                "source":reference,
                "parameters":{
                    "type":"array",
                    "items":{"type":"number","exclusiveMinimum":1e-7,"exclusiveMaximum":0.999_999_9},
                    "minItems":1,
                    "maxItems":32,
                    "description":"Distinct normalized interior split parameters strictly in (1e-7, 0.9999999), separated by more than 1e-7."
                }
            }),
        ),
        (
            "trim_curve",
            json!({"source":reference,"cutter":reference,"keep_point":point}),
        ),
        (
            "nurbs_surface",
            json!({"degree_u":{"type":"integer","minimum":1,"maximum":7},
                "degree_v":{"type":"integer","minimum":1,"maximum":7},
                "points":{"type":"array","minItems":2,"maxItems":32,
                    "description":"Rectangular U rows of V control points, at most 256 total. Each point is homogeneous [x*w,y*w,z*w,w], positive weights. Not interpolation samples.",
                    "items":{"type":"array","minItems":2,"maxItems":32,"items":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"number"}}}},
                "knots_u":{"type":"array","maxItems":40,"items":{"type":"number"},"description":"Full nondecreasing knot vector: count_u+degree_u+1 entries, including BOTH superfluous end knots. Positive active domain; multiplicity at most degree+1."},
                "knots_v":{"type":"array","maxItems":40,"items":{"type":"number"},"description":"Full knot vector: count_v+degree_v+1 entries, including both end knots. No fitting or automatic knot generation."}}),
        ),
        (
            "nurbs",
            json!({"degree":{"type":"integer","minimum":2,"maximum":7},
            "points":{"type":"array","minItems":3,"maxItems":64,"description":"Homogeneous weighted control points [x*w,y*w,z*w,w], not interpolation points. Positive weights; degree+1 or more points.","items":{"type":"array","minItems":4,"maxItems":4,"items":{"type":"number"}}},
            "knots":{"type":"array","maxItems":70,"description":"Nondecreasing openNURBS knot vector, length point_count+degree-1 (omit the two superfluous end knots).","items":{"type":"number"}},
            "closed":{"type":"boolean","description":"Expected closure; the host measures and refuses a mismatch."}}),
        ),
        (
            "attributes",
            // #1598: an in-place edit of a document object (validate refuses an earlier
            // step with attributes_require_existing_replacement), so not `reference`.
            json!({"source":{"type":"string","format":"uuid","maxLength":48,"description":"An existing object UUID from tool results (not an earlier step ID); the step's replace must be the same UUID."},
            "name":{"type":["string","null"],"minLength":1,"maxLength":96},
            "layer_id":{"type":["string","null"],"format":"uuid"},
            "color":{"type":["array","null"],"items":{"type":"integer","minimum":0,"maximum":255},"minItems":3,"maxItems":3},
            "visible":{"type":["boolean","null"]},
            "user_text":{"type":["object","null"],"maxProperties":16,"description":"Object user text: key (1-64 bytes) to value (up to 1024 bytes); null removes the key. Replaces nothing else.","additionalProperties":{"type":["string","null"],"maxLength":1024}}}),
        ),
        (
            "create_layer",
            json!({
                "name":{"type":"string","minLength":1,"maxLength":96},
                "parent_id":{"type":["string","null"],"format":"uuid"},
                "color":{"type":["array","null"],"items":{"type":"integer","minimum":0,"maximum":255},"minItems":3,"maxItems":3}
            }),
        ),
        (
            "update_layer",
            json!({
                "layer_id":{"type":"string","format":"uuid"},
                "name":{"type":["string","null"],"minLength":1,"maxLength":96},
                "color":{"type":["array","null"],"items":{"type":"integer","minimum":0,"maximum":255},"minItems":3,"maxItems":3},
                "visible":{"type":["boolean","null"]},
                "locked":{"type":["boolean","null"]},
                "make_current":{"type":["boolean","null"],"description":"Set true to make this layer current (must stay visible and unlocked); null or false leaves current layer unchanged."}
            }),
        ),
        (
            "create_group",
            json!({"object_ids":{"type":"array","items":{"type":"string","format":"uuid"},"minItems":1,"maxItems":MAX_GROUP_MEMBERS,"uniqueItems":true},
            "name":{"type":["string","null"],"minLength":1,"maxLength":96}}),
        ),
        (
            "command",
            crate::allowlisted_commands::action_schema_fields(),
        ),
        (
            "update_group",
            json!({"group_id":{"type":"string","format":"uuid"},
            "add":{"type":"array","items":{"type":"string","format":"uuid"},"minItems":0,"maxItems":MAX_GROUP_MEMBERS,"uniqueItems":true},
            "remove":{"type":"array","items":{"type":"string","format":"uuid"},"minItems":0,"maxItems":MAX_GROUP_MEMBERS,"uniqueItems":true}}),
        ),
        (
            "ungroup",
            json!({"group_id":{"type":"string","format":"uuid"}}),
        ),
        (
            "insert_block",
            json!({"definition":{"type":"string","minLength":1,"maxLength":MAX_BLOCK_NAME},
            "point":point,"rotation_degrees":{"type":"number"},"axis":point,"scale":point}),
        ),
        (
            "create_block",
            json!({"name":{"type":"string","minLength":1,"maxLength":96},
            "object_ids":{"type":"array","items":{"type":"string","format":"uuid"},"minItems":1,"maxItems":MAX_BLOCK_SOURCES,"uniqueItems":true},
            "base_point":point}),
        ),
        (
            "document_settings",
            json!({
                "unit_system":{"type":["string","null"],"minLength":1,"maxLength":64,"description":"Target fixed-scale UnitSystem name (e.g. Millimeters, Centimeters, Meters, Inches, Feet). Non-unit placeholders (None, Unset) and CustomUnits are refused."},
                "scale_geometry":{"type":["boolean","null"],"description":"Required explicit boolean when unit_system is specified: true scales all geometry, exact masters, and unedited absolute tolerance to preserve physical size; false leaves numbers unchanged."},
                "absolute_tolerance":{"type":["number","null"],"exclusiveMinimum":0,"maximum":1e6,"description":"Document absolute tolerance in target model units ([1e-12, 1e6])."},
                "angle_tolerance_degrees":{"type":["number","null"],"exclusiveMinimum":0,"maximum":90.0,"description":"Document angle tolerance in degrees ([1e-6, 90])."},
                "relative_tolerance":{"type":["number","null"],"exclusiveMinimum":0,"maximum":1.0,"description":"Document relative tolerance ratio ([1e-9, 1])."}
            }),
        ),
    ] {
        let mut fields = fields.as_object().unwrap().clone();
        fields.insert("op".into(), json!({"const":op}));
        let required: Vec<_> = if op == "update_layer" {
            vec!["op", "layer_id"]
        } else if op == "array" {
            vec!["op", "source", "kind", "count"]
        } else {
            fields
                .keys()
                .map(String::as_str)
                .filter(|key| !(op == "bevel" && *key == "edges"))
                .collect()
        };
        let mut variant = obj(json!(fields), required);
        if op == "undo_to" {
            variant["description"] = json!(
                "Undo or Redo to one narwhal_history step in its own single-step batch (publish=true, replace=null), after local approval every time, Build mode included. Only records this session published are crossed: a user edit or another session's record in between is refused by name and nothing changes. Stale step IDs and the current step are refused."
            );
        }
        if op == "update_group" {
            variant["description"] = json!(
                "Add and/or remove explicit existing unlocked object UUIDs on one existing group by stable group_id in its own single-step batch (publish=true, replace=null). At least one of add or remove must be non-empty. Unknown groups, non-member removals, duplicate/already-present adds, overlapping add/remove, and invalid UUIDs are refused. Removing the last member detaches membership while retaining the empty group-table row until Purge Groups."
            );
        }
        if op == "ungroup" {
            variant["description"] = json!(
                "Detach all members of one existing non-empty group by stable group_id in its own single-step batch (publish=true, replace=null). Retains the empty group-table row to avoid index-shift hazards until Purge Groups; unknown or already-empty groups are refused."
            );
        }
        if op == "insert_block" {
            variant["description"] = json!(
                "Place one instance of an existing block definition (name from narwhal_blocks) on the current layer in its own single-step batch (publish=true, replace=null). The placement is translate(point) * rotate(rotation_degrees about axis) * scale(scale); scale is positive. Unknown definition names are refused."
            );
        }
        if op == "create_block" {
            variant["description"] = json!(
                "Make a new block definition of 1-64 existing objects in its own single-step batch (publish=true, replace=null). base_point becomes the definition's origin; the objects become definition members and one instance at base_point takes their place. Geometry stays exact. Taken names and locked, hidden or member objects are refused."
            );
        }
        if op == "document_settings" {
            variant["description"] = json!(
                "Update document unit system and/or tolerances (absolute, angle in degrees, relative) in its own single-step batch (publish=true, replace=null). Changing unit_system requires an explicit boolean scale_geometry (true scales geometry and exact masters with display proxies; false keeps numbers unchanged); the approval card shows whether geometry is scaled."
            );
        }
        if op == "mirror" {
            variant["description"] = json!(
                "Exact reflection of source across the plane defined by origin and unit(normal) (M = I - 2 n n^T, det = -1). Applies mandatory solid orientation fix so mirrored solids remain closed, airtight, and outward-normal with preserved analytic face types and exact master/recipe."
            );
        }
        if op == "array" {
            variant["description"] = json!(
                "Exact linear or polar copy array yielding count (2..=64) new exact objects carrying recipes, leaving source untouched at k=0. Linear uses offset (k*offset for k=1..=count); polar uses axis_origin, axis_direction, and angle_degrees (for +/-360 deg, step=angle/(count+1); else step=angle/count, k=1..=count). Must have publish=true and replace=null; cannot be referenced as a single source."
            );
        }
        if op == "loft" {
            variant["description"] = json!(
                "Constructs an exact smooth surface through section curves. Does NOT cap a closed solid; inspect airtightness before any solid claim."
            );
        }
        if op == "revolve" {
            variant["description"] = json!(
                "Exact revolution of a curve around the line from axis_start to axis_end. Positive sweep end_degrees-start_degrees must be <=360 degrees. Closed profiles can yield solids; open profiles or partial turns can yield surfaces. solid=true REQUIRES actual airtight-solid validation; it does not automatically cap surfaces. No faceting or guessed closure."
            );
        }
        if op == "pipe" {
            variant["description"] = json!(
                "Exact constant-radius circular sweep along an earlier curve or inspected curve UUID, preserving its analytic/NURBS rail. cap=true requests a verified airtight solid; cap=false permits an open surface. Closed rails may yield closed shells rather than classified solids; cap=true is refused unless actual airtight-solid validation succeeds. Tight/self-intersecting rails may be refused; no mesh fallback."
            );
        }
        if op == "boolean" {
            variant["description"] = json!(
                "Both operands must already be exact airtight solids. Open loft surfaces/skins and curves are not solid boolean operands."
            );
        }
        if op == "join" {
            variant["description"] = json!(
                "Exact Join (not a boolean): unifies exactly ONE connected group of 2-16 exact Brep sources. A connected group may remain an OPEN surface and can be capped later; the result is published only when it consumes every requested source. Disconnected sources, duplicates or a source consumed partially are REFUSED, not silently dropped. No faceted fallback."
            );
        }
        if op == "cap" {
            variant["description"] = json!(
                "Cap a single exact Brep's planar boundaries with analytic planar faces, yielding one airtight solid. Nonplanar boundaries cannot be capped and are refused with the kernel reason; there is no faceted fallback. The source is unchanged. For a closed-section Normal loft with planar ends, create the loft surface with publish=false, then cap that earlier step ID; do not boolean an open loft."
            );
        }
        if op == "bevel" {
            variant["description"] = json!(
                "Exact analytic rolling-ball fillet (chamfer=false) or flat chamfer (chamfer=true) via OpenCASCADE. Omit edges to bevel all edges; supply 1..=256 revision-pinned {edge_index, source_revision} items for selected edges. Stale revisions, empty arrays, duplicates, or unknown/out-of-range edge indices are refused by name and never widened to all edges."
            );
        }
        if op == "create_layer" {
            variant["description"] = json!(
                "Create one empty layer in its own single-step batch (publish=true, replace=null), distinct from assigning objects via attributes. Specify parent_id=null for a root layer or an existing unlocked visible parent layer UUID. Duplicate sibling names, locked/hidden parents, deletion, reparenting and mass reassignment are refused."
            );
        }
        if op == "command" {
            variant["description"] = json!(
                "Run one allowlisted non-interactive exact-CAD registry command (Line, Circle, Polyline, Arc, Plane) with strictly typed options, finite 3D points, and explicit object UUIDs inside the batch's single Undo record. Unlisted commands, unknown options, wrong option types, missing/extra points, and unexpected prompts are refused by name; no paths, shell, URLs, or faceted fallback."
            );
        }
        if op == "update_layer" {
            variant["description"] = json!(
                "Update one existing layer's name, RGB color, visibility, lock state, or current-layer status in its own single-step batch (publish=true, replace=null). Null or absent optional fields preserve existing values; at least one update must be requested. Sibling name uniqueness is enforced. Hiding or locking the current layer, or making a hidden or locked layer current without unhiding/unlocking it, is refused. Reparenting and deletion are refused."
            );
        }
        if op == "offset_curve" {
            variant["description"] = json!(
                "Offset a planar curve by signed distance in the plane with plane_normal. Preserves exact geometry (an offset circle stays a degree-2 rational NurbsCurve of radius r+distance; planar polylines yield exact polylines; nonplanar sources, free-form curves lacking an exact NURBS offset, degenerate inward offsets, and plane mismatches are refused by name)."
            );
        }
        if op == "split_curve" {
            variant["description"] = json!(
                "Split source curve at distinct normalized interior parameters in (1e-7, 0.9999999), publishing exact pieces whose joined arc length equals the original within tolerance. Never returns polyline approximations for curved sources (only existing polyline sources may split into polylines); cannot use replace or be referenced as a single-curve step."
            );
        }
        if op == "trim_curve" {
            variant["description"] = json!(
                "Trim source curve by intersecting it with cutter and keeping the exact curve piece nearest keep_point. Missing intersections, ambiguous keep_point ties, self-trimming, and polyline approximations of curved sources (only existing polyline sources may trim into polylines) are refused by name."
            );
        }
        variants.push(variant);
    }
    obj(
        json!({"label":{"type":"string","maxLength":128},"steps":{"type":"array","minItems":1,"maxItems":MAX_STEPS,"items":obj(json!({
        "id":{"type":"string","minLength":1,"maxLength":48,"pattern":"^[A-Za-z0-9_-]+$"},"name":{"type":"string","maxLength":96},"publish":{"type":"boolean"},
        "replace":{"type":["string","null"],"description":"Existing UUID to replace without changing identity, or null to append."},
        "action":{"oneOf":variants}}),vec!["id","name","publish","replace","action"])}}),
        vec!["label", "steps"],
    )
}
pub fn definition() -> crate::provider::ToolDefinition {
    crate::provider::ToolDefinition{name:"narwhal_model".into(),parameters:schema(),description:"Exact CAD transaction. nurbs_surface: U/V degree1-7, <=32 controls/axis,256 total, homogeneous U rows/V columns, FULL knots; inspect surface_data before replacement. Not necessarily solid. Curves: smooth cubic interpolation or rational NURBS degree2-7, <=64 homogeneous controls, exact knots; exact offset_curve/split_curve/trim_curve preserve exact NURBS for curved sources (polyline outputs only for polyline inputs; inexact offsets refused). Exact primitives/transforms/mirror/array(linear|polar, 2-64)/extrusion, pipe (cap requires solidity), revolve (solid requires solidity), smooth loft, analytic booleans, connected-Brep Join (not boolean), planar Cap to airtight solid, all-edge or selected-edge (1-256 revision-pinned) fillet/chamfer. Attributes: name/RGB/visibility/unlocked layer UUID/user_text (<=16 keys of 1-64 bytes, values <=1024 bytes, null removes a key); source=replace, publish=true; null preserves. UndoTo: single-step publish=true,replace=null; step_id from narwhal_history; own records only. CreateLayer: single-step publish=true,replace=null; explicit root parent_id=null or unlocked visible parent UUID. No delete/reparent/reassign. CreateGroup: single-step publish=true,replace=null; 1-64 existing non-nil UUIDs, stable group_id. DocumentSettings: single-step publish=true,replace=null; unit_system with explicit scale_geometry boolean and/or tolerances. UpdateLayer: single-step publish=true,replace=null; existing layer_id UUID, optional name/color/visible/locked/make_current (null preserves); refuses hiding/locking current layer. UpdateGroup/Ungroup: single-step publish=true,replace=null; existing group_id. InsertBlock/CreateBlock: single-step publish=true,replace=null; definitions from narwhal_blocks. Thickness: untransformed extrusion recipes only. Outline: curve/extrusion profile to World XY, not general Brep silhouette. Dependencies use earlier step IDs; inspect existing UUIDs. publish=false: intermediates. replace=null: append; UUID: edit. Review needs approval; Build separate authorization. No file/shell. State unit defaults. Inspect receipts/results; appearance unverified, assemblies not unified.".into()}
}

#[cfg(test)]
mod tests {
    use super::*;
    fn context() -> Context {
        Context {
            document_session: "doc".into(),
            fingerprint: "a".repeat(64),
            units: "Millimeters".into(),
            tolerance: 0.001,
            command_idle: true,
            undo_ready: true,
            layer_available: true,
            undo_top_serial: 0,
        }
    }
    fn batch() -> Batch {
        serde_json::from_value(json!({"label":"part","steps":[{"id":"outline","name":"Outline","publish":false,"replace":null,"action":{"op":"circle","center":[0,0,0],"radius":20}},{"id":"part","name":"Part","publish":true,"replace":null,"action":{"op":"extrude","source":"outline","distance":12,"direction":[0,0,1],"solid":true}}]})).unwrap()
    }
    fn owner() -> Token {
        Token {
            conversation: 1,
            generation: 1,
            request: 1,
        }
    }
    #[test]
    fn surface_net_validation_and_schema() {
        let action = json!({"op":"nurbs_surface","degree_u":2,"degree_v":1,
            "points":[[[1,0,0,1],[1,0,3,1]],[[1,1,0,1],[1,1,3,1]],[[0,1,0,1],[0,1,3,1]]],
            "knots_u":[0,0,0,1,1,1],"knots_v":[0,0,1,1]});
        let valid = |v: Value| serde_json::from_value::<Action>(v).unwrap().validate(0.001);
        assert!(valid(action.clone()));
        for (field, value) in [
            ("degree_u", json!(0)),
            ("degree_v", json!(8)),
            ("knots_u", json!([0, 0, 0, 0, 0, 0])),
            ("knots_u", json!([0, 0, 0, 1, 0, 1])),
            ("knots_v", json!([0, 1])),
            (
                "points",
                json!([[[0, 0, 0, 1]], [[0, 0, 0, 1], [0, 0, 0, 1]]]),
            ),
        ] {
            let mut bad = action.clone();
            bad[field] = value;
            assert!(!valid(bad), "{field}");
        }
        for weight in [0.0, -1.0, 1e-10] {
            let mut bad = action.clone();
            bad["points"][1][1][3] = json!(weight);
            assert!(!valid(bad));
        }
        let mut bad = action.clone();
        bad["points"] = json!(vec![vec![[0., 0., 0., 1.]; 17]; 16]);
        bad["knots_u"] = json!((0..19).map(|i| i as f64).collect::<Vec<_>>());
        bad["knots_v"] = json!((0..19).map(|i| i as f64).collect::<Vec<_>>());
        assert!(!valid(bad));
        assert!(schema().to_string().contains("nurbs_surface"));
        let mut typed: Action = serde_json::from_value(action).unwrap();
        if let Action::NurbsSurface {
            points, knots_u, ..
        } = &mut typed
        {
            points[0][0][0] = f64::NAN;
            assert!(!points[0][0][0].is_finite());
            knots_u[0] = f64::INFINITY;
        }
        assert!(!typed.validate(0.001));
    }

    #[test]
    fn explicit_nurbs_requires_smooth_degree_positive_weights_and_valid_knot_domain() {
        let value = json!({"op":"nurbs","degree":3,"closed":false,"points":[[0,0,0,1],[1,2,0,1],[3,2,0,1],[4,0,0,1]],"knots":[0,0,0,1,1,1]});
        let action: Action = serde_json::from_value(value.clone()).unwrap();
        assert!(action.validate(0.01));
        for (path, bad) in [
            ("/degree", json!(1)),
            ("/degree", json!(8)),
            ("/points/1/3", json!(0)),
            ("/points/1/3", json!(-1)),
            ("/knots/3", json!(-1)),
            ("/knots", json!([0, 0, 0, 0, 0, 0])),
            ("/knots", json!([0, 0, 1, 1])),
        ] {
            let mut v = value.clone();
            *v.pointer_mut(path).unwrap() = bad;
            let action: Action = serde_json::from_value(v).unwrap();
            assert!(!action.validate(0.01), "{path}");
        }
    }

    #[test]
    fn user_text_edits_are_bounded_and_verified_against_the_receipt() {
        let named = |n: usize| {
            json!({"request_id":"n1","batch":{"label":"N","steps":[{"id":"a","name":"A","publish":true,
                "replace":"12345678-1234-1234-1234-123456789abc","action":{"op":"attributes",
                "source":"12345678-1234-1234-1234-123456789abc","name":"n".repeat(n)}}]}})
        };
        for (n, want) in [(96, Ok(())), (97, Err("attributes_name_over_96_bytes"))] {
            assert_eq!(
                validate_mcp("narwhal.model", named(n).as_object().unwrap()),
                want
            );
        }
        let id = "00000000-0000-0000-0000-000000000001";
        let batch = |user_text: Value| -> Batch {
            serde_json::from_value(
                json!({"label":"Text","steps":[{"id":"t","name":"Text","publish":true,"replace":id,
                "action":{"op":"attributes","source":id,"user_text":user_text}}]}),
            )
            .unwrap()
        };
        let ok = batch(json!({"a":"1","b":"two","gone":null}));
        assert_eq!(ok.validate(0.01), Ok(()));
        let receipt = json!({"attributes":{"user_text":{"a":"1","b":"two"}}});
        assert!(ok.steps[0].action.attributes_verified(&receipt));
        for bad in [
            json!({"attributes":{"user_text":{"a":"1"}}}),
            json!({"attributes":{"user_text":{"a":"1","b":"two","gone":"x"}}}),
            json!({"attributes":{"user_text":{"a":"9","b":"two"}}}),
        ] {
            assert!(!ok.steps[0].action.attributes_verified(&bad));
        }
        let many: serde_json::Map<String, Value> =
            (0..17).map(|i| (format!("k{i}"), json!("v"))).collect();
        for (edits, code) in [
            (Value::Object(many), "user_text_over_16_keys"),
            (
                json!({"Key": "1", "key": "2"}),
                "user_text_keys_differ_only_by_case",
            ),
            (json!({"": "v"}), "invalid_user_text_key_1_to_64_bytes"),
            (
                json!({"k".repeat(65): "v"}),
                "invalid_user_text_key_1_to_64_bytes",
            ),
            (
                json!({"k": "v".repeat(1025)}),
                "user_text_value_over_1024_bytes",
            ),
        ] {
            assert_eq!(batch(edits).validate(0.01), Err(code));
        }
        assert_eq!(batch(json!({"k": "v".repeat(1024)})).validate(0.01), Ok(()));
    }

    #[test]
    fn attribute_edits_are_bounded_existing_uuid_replacements_only() {
        let id = "00000000-0000-0000-0000-000000000001";
        let value = json!({"label":"Style","steps":[{"id":"style","name":"Style","publish":true,"replace":id,"action":{"op":"attributes","source":id,"name":"Whale eye","color":[30,40,60],"visible":false,"layer_id":null}}]});
        let mut b: Batch = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(b.validate(0.01), Ok(()));
        let receipt = json!({"name":"Whale eye","attributes":{"color":[30,40,60,255],"color_source":"ObjectColorSource.ColorFromObject","visible":false}});
        assert!(b.steps[0].action.attributes_verified(&receipt));
        for (path, value) in [
            ("/name", json!("Unchanged")),
            ("/attributes/color", json!([0, 0, 0, 255])),
            (
                "/attributes/color_source",
                json!("ObjectColorSource.ColorFromLayer"),
            ),
            ("/attributes/visible", json!(true)),
        ] {
            let mut bad = receipt.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(!b.steps[0].action.attributes_verified(&bad));
        }
        b.steps[0].replace = None;
        assert_eq!(
            b.validate(0.01),
            Err("attributes_require_existing_replacement")
        );
        b.steps[0].replace = Some(id.into());
        b.steps[0].publish = false;
        assert!(b.validate(0.01).is_err());
        for bad in [
            json!({"op":"attributes","source":id,"name":"\n"}),
            json!({"op":"attributes","source":id,"layer_id":"Default"}),
            json!({"op":"attributes","source":id}),
        ] {
            let mut v = value.clone();
            v["steps"][0]["action"] = bad;
            assert!(
                serde_json::from_value::<Batch>(v)
                    .unwrap()
                    .validate(0.01)
                    .is_err()
            );
        }
        let mut v = value;
        v["steps"][0]["action"]["color"] = json!([256, 0, 0]);
        assert!(serde_json::from_value::<Batch>(v).is_err());
    }

    #[test]
    fn revolve_contract_rejects_bad_axis_sweep_and_unresolved_profiles() {
        let mut value = json!({"label":"revolution","steps":[
            {"id":"profile","name":"Profile","publish":false,"replace":null,
             "action":{"op":"circle","center":[20,0,0],"radius":3}},
            {"id":"turn","name":"Turn","publish":true,"replace":null,
             "action":{"op":"revolve","source":"profile","axis_start":[0,0,0],"axis_end":[0,0,1],
                       "start_degrees":0,"end_degrees":360,"solid":true}}]});
        let valid: Batch = serde_json::from_value(value.clone()).unwrap();
        assert!(valid.validate(0.001).is_ok());
        assert_eq!(valid.steps[1].action.references(), vec!["profile"]);
        for (key, bad) in [
            ("axis_end", json!([0, 0, 0])),
            ("axis_start", json!([1e9, 0, 0])),
            ("start_degrees", json!(360)),
            ("end_degrees", json!(361)),
            ("end_degrees", json!(-90)),
        ] {
            let mut bad_value = value.clone();
            bad_value["steps"][1]["action"][key] = bad;
            let batch: Batch = serde_json::from_value(bad_value).unwrap();
            assert_eq!(batch.validate(0.001), Err("invalid_modeling_step"));
        }
        value["steps"][1]["action"]["source"] = json!("missing");
        let batch: Batch = serde_json::from_value(value).unwrap();
        assert_eq!(batch.validate(0.001), Err("unresolved_modeling_reference"));
    }
    #[test]
    fn pipe_schema_dependencies_and_radius_are_validated_without_geometry_execution() {
        let mut value = json!({"label":"sweep","steps":[
            {"id":"rail","name":"Rail","publish":false,"replace":null,
             "action":{"op":"circle","center":[0,0,0],"radius":20}},
            {"id":"pipe","name":"Pipe","publish":true,"replace":null,
             "action":{"op":"pipe","source":"rail","radius":3,"cap":true}}]});
        let valid: Batch = serde_json::from_value(value.clone()).unwrap();
        assert!(valid.validate(0.001).is_ok());
        assert_eq!(valid.steps[1].action.references(), vec!["rail"]);
        assert!(schema().to_string().contains("\"pipe\""));
        for radius in [-1., 0., 0.0001, 1e20] {
            value["steps"][1]["action"]["radius"] = json!(radius);
            let invalid: Batch = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(invalid.validate(0.001), Err("invalid_modeling_step"));
        }
        value["steps"][1]["action"]["radius"] = json!(3);
        value["steps"][1]["action"]["source"] = json!("missing");
        let invalid: Batch = serde_json::from_value(value).unwrap();
        assert_eq!(
            invalid.validate(0.001),
            Err("unresolved_modeling_reference")
        );
    }
    #[test]
    fn inspection_directions_produce_orthonormal_right_handed_camera_bases() {
        for direction in [
            [0., 0., 1.],
            [0., 0., -1.],
            [1., -1., 1.],
            [0., 1., 0.],
            [1e6, 0., 0.],
        ] {
            let result = view_basis(direction).unwrap();
            let rows: [[f64; 3]; 3] =
                serde_json::from_value(result["rotation_rows"].clone()).unwrap();
            for a in 0..3 {
                for b in 0..3 {
                    let dot = (0..3).map(|r| rows[r][a] * rows[r][b]).sum::<f64>();
                    assert!((dot - if a == b { 1. } else { 0. }).abs() < 1e-12);
                }
            }
            let norm = direction.iter().map(|v| v * v).sum::<f64>().sqrt();
            for i in 0..3 {
                assert!((rows[i][2] - direction[i] / norm).abs() < 1e-12);
            }
            let determinant = rows[0][0] * (rows[1][1] * rows[2][2] - rows[1][2] * rows[2][1])
                - rows[0][1] * (rows[1][0] * rows[2][2] - rows[1][2] * rows[2][0])
                + rows[0][2] * (rows[1][0] * rows[2][1] - rows[1][1] * rows[2][0]);
            assert!((determinant - 1.).abs() < 1e-12);
            let args = serde_json::from_value(json!({"object_ids":["00000000-0000-0000-0000-000000000001"],"view_direction":direction})).unwrap();
            assert!(crate::catalog::validate_frame(&args).is_ok());
        }
        for direction in [
            [0.; 3],
            [f64::NAN, 0., 1.],
            [f64::INFINITY, 1., 0.],
            [1e7, 0., 0.],
        ] {
            assert!(view_basis(direction).is_err());
        }
        for direction in [
            json!(null),
            json!([0, 0, 0]),
            json!([1, 2]),
            json!(["1", 2, 3]),
            json!([1e7, 0, 0]),
        ] {
            let args = serde_json::from_value(json!({"object_ids":["00000000-0000-0000-0000-000000000001"],"view_direction":direction})).unwrap();
            assert!(crate::catalog::validate_frame(&args).is_err());
        }
    }
    #[test]
    fn perspective_fit_contains_bounding_sphere_and_rejects_bad_input() {
        let fitted = framing(vec![[[19.0, -6.0, 0.0], [31.0, 6.0, 12.0]]], [1.4, 2.0]).unwrap();
        assert_eq!(fitted["center"], json!([25.0, 0.0, 6.0]));
        let distance = fitted["distance"].as_f64().unwrap();
        let radius = 108.0_f64.sqrt();
        assert!(distance > radius * 5.0_f64.sqrt());
        assert!(framing(vec![], [1.0, 1.0]).is_err());
        assert!(framing(vec![[[1.0; 3], [0.0; 3]]], [1.0, 1.0]).is_err());
        assert!(framing(vec![[[0.0; 3], [1.0; 3]]], [f64::NAN, 1.0]).is_err());
        assert!(framing(vec![[[0.0; 3], [1.0; 3]]], [0.0, 1.0]).is_err());
    }

    #[test]
    fn hyphenated_step_ids_match_schema_and_resolve_dependencies() {
        let mut b = batch();
        b.steps[0].id = "body-outline".into();
        if let Action::Extrude { source, .. } = &mut b.steps[1].action {
            *source = "body-outline".into();
        }
        assert_eq!(b.validate(0.01), Ok(()));
        assert_eq!(
            schema()["properties"]["steps"]["items"]["properties"]["id"]["pattern"],
            "^[A-Za-z0-9_-]+$"
        );
        for bad in ["body/outline", "body outline", "", "body\noutline"] {
            b.steps[0].id = bad.into();
            assert_eq!(b.validate(0.01), Err("invalid_modeling_step"));
        }
    }

    #[test]
    fn dependencies_and_strict_arguments() {
        let b = batch();
        assert!(b.validate(0.001).is_ok());
        let mut bad = b.clone();
        bad.steps.swap(0, 1);
        assert_eq!(bad.validate(0.001), Err("unresolved_modeling_reference"));
        let mut bad = b.clone();
        bad.steps[1].action = Action::Sphere {
            center: [0.; 3],
            radius: -1.,
        };
        assert!(bad.validate(0.001).is_err());
        let mut raw = serde_json::to_value(b).unwrap();
        raw["steps"][0]["action"]["code"] = json!("eval");
        assert!(serde_json::from_value::<Batch>(raw).is_err());
    }
    #[test]
    fn approval_consumption_replay_staleness_and_build() {
        let mut gate = Gate::default();
        assert_eq!(gate.mode(), Mode::Review);
        let descriptor = gate.stage(owner(), "a".into(), batch(), context()).unwrap();
        let ticket: Ticket = serde_json::from_value(descriptor["ticket"].clone()).unwrap();
        assert_eq!(
            gate.consume(&ticket, &context()).unwrap_err(),
            "modeling_approval_required"
        );
        gate.decide(&ticket, &context(), true).unwrap();
        gate.consume(&ticket, &context()).unwrap();
        assert!(gate.consume(&ticket, &context()).is_err());
        assert!(gate.stage(owner(), "a".into(), batch(), context()).is_err());
        gate.publication(&ticket, json!({"code":"failed","applied":false}), true)
            .unwrap();
        assert!(gate.publication(&ticket, json!({}), true).is_err());
        gate.set_mode(Mode::Build).unwrap();
        let staged = gate.stage(owner(), "b".into(), batch(), context()).unwrap();
        assert_eq!(staged["status"], "modeling_approved");
        let ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
        let mut stale = context();
        stale.fingerprint = "b".repeat(64);
        assert!(gate.consume(&ticket, &stale).is_err());
        gate.clear();
        assert_eq!(gate.mode(), Mode::Review);
    }
    #[test]
    fn explicit_2d_is_not_an_invented_relief_and_dimensions_are_measured() {
        let mut gate = Gate::default();
        gate.request_intent("Make a whale in 2D");
        let staged = gate
            .stage(owner(), "2d".into(), batch(), context())
            .unwrap();
        assert_eq!(staged["require_planar"], true);
        assert!(check_planar_output(&json!({"objects":[{"type":"Brep","solid":true}]})).is_err());
        for usable in [Value::Null, json!(false)] {
            assert_eq!(
                check_planar_output(
                    &json!({"objects":[{"type":"NurbsCurve","planar":true,"closed":true,"profile_usable_for_solid":usable}]})
                ),
                Err("modeling_planar_profile_unverified")
            );
        }
        assert!(check_planar_output(&json!({"objects":[{"type":"NurbsCurve","planar":true,"closed":true,"profile_usable_for_solid":true}]})).is_ok());
        assert!(
            check_planar_output(
                &json!({"objects":[{"type":"NurbsCurve","solid":false,"planar":true}]})
            )
            .is_ok()
        );
        let b:Batch=serde_json::from_value(json!({"label":"sphere","steps":[{"id":"s","name":"sphere","publish":true,"replace":null,"action":{"op":"sphere","center":[10,0,0],"radius":4}}]})).unwrap();
        let mut output = json!({"applied":true,"objects":[{"step":"s","object_id":"00000000-0000-0000-0000-000000000001","valid":true,"bounds":[[6,-4,-4],[14,4,4]],"volume":4./3.*std::f64::consts::PI*64.}]});
        b.check_output(&output, 0.001).unwrap();
        output["objects"][0]["bounds"][1][0] = json!(15);
        assert_eq!(
            b.check_output(&output, 0.001),
            Err("modeling_dimensions_unverified")
        );
    }
    #[test]
    fn fabricated_success_is_not_a_receipt() {
        let mut gate = Gate::default();
        gate.set_mode(Mode::Build).unwrap();
        let staged = gate.stage(owner(), "x".into(), batch(), context()).unwrap();
        let t = serde_json::from_value(staged["ticket"].clone()).unwrap();
        gate.consume(&t, &context()).unwrap();
        assert!(
            gate.publication(&t, json!({"applied":true,"objects":[]}), false)
                .is_err()
        );
        gate.publication(&t, json!({"code":"unknown","applied":null}), true)
            .unwrap();
        let mut forged = gate.result(&t).unwrap();
        forged.is_error = false;
        assert!(gate.check_result(&owner(), &forged).is_err());
    }
    #[test]
    fn cylinder_subtraction_fails_closed_when_source_volume_is_missing() {
        let cyl_stock_uuid = "11111111-1111-4111-8111-111111111111";
        let out_uuid = "22222222-2222-4222-8222-222222222222";
        let cyl_sub_batch: Batch = serde_json::from_value(json!({
            "label": "cyl-sub",
            "steps": [
                {
                    "id": "cutter",
                    "name": "Cutter",
                    "publish": false,
                    "replace": null,
                    "action": {"op": "cylinder", "center": [50, 50, 0], "radius": 1, "height": 4}
                },
                {
                    "id": "diff",
                    "name": "Cut",
                    "publish": true,
                    "replace": null,
                    "action": {"op": "boolean", "left": cyl_stock_uuid, "right": "cutter", "kind": "difference"}
                }
            ]
        }))
        .unwrap();
        let cyl_stock_missing_source_vol = json!({
            "applied": true,
            "objects": [{
                "step": "diff",
                "object_id": out_uuid,
                "valid": true,
                "solid": true,
                "airtight": true,
                "bounds": [[-5, -5, 0], [5, 5, 4]],
                "volume": 100.0 * std::f64::consts::PI,
                "face_types": {"PLANE": 2, "CYLINDER": 1}
            }]
        });
        assert_eq!(
            cyl_sub_batch.check_output(&cyl_stock_missing_source_vol, 0.001),
            Err("subtraction_evidence_unavailable")
        );

        let missing_both = json!({
            "applied": true,
            "objects": [{
                "step": "diff",
                "object_id": out_uuid,
                "valid": true,
                "solid": true,
                "airtight": true,
                "bounds": [[-5, -5, 0], [5, 5, 4]],
                "volume": 100.0 * std::f64::consts::PI
            }]
        });
        assert_eq!(
            cyl_sub_batch.check_output(&missing_both, 0.001),
            Err("subtraction_evidence_unavailable")
        );

        let genuine_removal = json!({
            "applied": true,
            "objects": [{
                "step": "diff",
                "object_id": out_uuid,
                "valid": true,
                "solid": true,
                "airtight": true,
                "bounds": [[-5, -5, 0], [5, 5, 4]],
                "source_volume": 100.0 * std::f64::consts::PI,
                "volume": 90.0 * std::f64::consts::PI,
                "face_types": {"PLANE": 2, "CYLINDER": 2}
            }]
        });
        assert_eq!(cyl_sub_batch.check_output(&genuine_removal, 0.001), Ok(()));
    }

    #[test]
    fn offset_curve_schema_validation_and_receipt_exactness() {
        let schema_json = schema().to_string();
        assert!(schema_json.contains("\"offset_curve\""));

        let valid: Batch = serde_json::from_value(json!({
            "label": "offset-circle",
            "steps": [
                {"id": "c", "name": "C", "publish": false, "replace": null,
                 "action": {"op": "circle", "center": [1.0, 2.0, 0.0], "radius": 10.0}},
                {"id": "o", "name": "O", "publish": true, "replace": null,
                 "action": {"op": "offset_curve", "source": "c", "distance": 2.5, "plane_normal": [0.0, 0.0, 1.0]}}
            ]
        }))
        .unwrap();
        assert_eq!(valid.validate(0.001), Ok(()));
        assert_eq!(valid.steps[1].action.references(), vec!["c"]);

        for (field, bad_val) in [
            ("distance", json!(0.0)),
            ("distance", json!(1e-5)),
            ("distance", json!(-1e-5)),
            ("distance", json!(1e9)),
            ("plane_normal", json!([0.0, 0.0, 0.0])),
            ("plane_normal", json!([1e9, 0.0, 0.0])),
        ] {
            let mut bad = serde_json::to_value(&valid).unwrap();
            bad["steps"][1]["action"][field] = bad_val;
            let parsed: Batch = serde_json::from_value(bad).unwrap();
            assert_eq!(
                parsed.validate(0.001),
                Err("invalid_modeling_step"),
                "{field}"
            );
        }

        let mut unresolved = valid.clone();
        unresolved.steps[1].action = Action::OffsetCurve {
            source: "missing".into(),
            distance: 1.0,
            plane_normal: [0.0, 0.0, 1.0],
        };
        assert_eq!(
            unresolved.validate(0.001),
            Err("unresolved_modeling_reference")
        );

        let out_id = "11111111-1111-4111-8111-111111111111";
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let exact_receipt = json!({
            "applied": true,
            "objects": [{
                "step": "o",
                "object_id": out_id,
                "valid": true,
                "type": "NurbsCurve",
                "degree": 2,
                "closed": true,
                "planar": true,
                "solid": false,
                "bounds": [[-11.5, -10.5, 0.0], [13.5, 14.5, 0.0]],
                "nurbs": {
                    "available": true,
                    "degree": 2,
                    "closed": true,
                    "points": [[13.5, 2.0, 0.0, 1.0], [13.5 * w, 14.5 * w, 0.0, w], [1.0, 14.5, 0.0, 1.0]]
                }
            }]
        });
        assert_eq!(valid.check_output(&exact_receipt, 0.001), Ok(()));

        // Mutation check at Rust receipt layer: a polyline approximation of an offset circle must be refused.
        let mut polyline_receipt = exact_receipt.clone();
        polyline_receipt["objects"][0]["type"] = json!("PolylineCurve");
        polyline_receipt["objects"][0]["degree"] = json!(1);
        assert_eq!(
            valid.check_output(&polyline_receipt, 0.001),
            Err("modeling_curve_unverified")
        );

        let mut wrong_radius = exact_receipt.clone();
        wrong_radius["objects"][0]["bounds"] = json!([[-9.0, -8.0, 0.0], [11.0, 12.0, 0.0]]);
        assert_eq!(
            valid.check_output(&wrong_radius, 0.001),
            Err("modeling_dimensions_unverified")
        );

        let mut non_rational = exact_receipt.clone();
        non_rational["objects"][0]["nurbs"]["points"] = json!([
            [13.5, 2.0, 0.0, 1.0],
            [13.5, 14.5, 0.0, 1.0],
            [1.0, 14.5, 0.0, 1.0]
        ]);
        assert_eq!(
            valid.check_output(&non_rational, 0.001),
            Err("modeling_curve_unverified")
        );

        // Bounds check applies regardless of normal vector magnitude (e.g. [2e-6, 0, 1]).
        let mut unnormalized = valid;
        unnormalized.steps[1].action = Action::OffsetCurve {
            source: "c".into(),
            distance: 2.5,
            plane_normal: [2e-6, 0.0, 1.0],
        };
        assert_eq!(unnormalized.validate(0.001), Ok(()));
        assert_eq!(
            unnormalized.check_output(&wrong_radius, 0.001),
            Err("modeling_dimensions_unverified")
        );

        // L-shaped polyline UUID chain: both direct UUID and unpublished intermediate accept
        // exact PolylineCurve only when source_is_polyline is true, and forbid it otherwise.
        let poly_uuid = "44444444-4444-4444-8444-444444444444";
        let poly_chain: Batch = serde_json::from_value(json!({
            "label": "poly-chain",
            "steps": [
                {"id": "o1", "name": "O1", "publish": false, "replace": null,
                 "action": {"op": "offset_curve", "source": poly_uuid, "distance": 1.0, "plane_normal": [0, 0, 1]}},
                {"id": "o2", "name": "O2", "publish": true, "replace": null,
                 "action": {"op": "offset_curve", "source": "o1", "distance": 1.0, "plane_normal": [0, 0, 1]}}
            ]
        }))
        .unwrap();
        assert_eq!(poly_chain.validate(0.001), Ok(()));
        let poly_receipt = json!({
            "applied": true,
            "objects": [{
                "step": "o2",
                "object_id": out_id,
                "valid": true,
                "type": "PolylineCurve",
                "degree": 1,
                "closed": false,
                "solid": false,
                "source_is_polyline": true,
                "bounds": [[0.0, 0.0, 0.0], [5.0, 5.0, 0.0]]
            }]
        });
        assert_eq!(poly_chain.check_output(&poly_receipt, 0.001), Ok(()));
        let mut nonpoly_uuid_receipt = poly_receipt;
        nonpoly_uuid_receipt["objects"][0]["source_is_polyline"] = json!(false);
        assert_eq!(
            poly_chain.check_output(&nonpoly_uuid_receipt, 0.001),
            Err("modeling_curve_unverified")
        );
    }

    #[test]
    fn split_curve_schema_validation_and_multi_piece_receipt_checks() {
        let schema_json = schema().to_string();
        assert!(schema_json.contains("\"split_curve\""));

        let valid: Batch = serde_json::from_value(json!({
            "label": "split-nurbs",
            "steps": [
                {"id": "c", "name": "C", "publish": false, "replace": null,
                 "action": {"op": "curve", "points": [[0,0,0],[2,3,0],[5,2,0],[8,0,0]], "closed": false}},
                {"id": "sp", "name": "Sp", "publish": true, "replace": null,
                 "action": {"op": "split_curve", "source": "c", "parameters": [0.25, 0.75]}}
            ]
        }))
        .unwrap();
        assert_eq!(valid.validate(0.001), Ok(()));
        assert_eq!(valid.steps[1].action.references(), vec!["c"]);

        for bad_params in [
            json!([]),
            json!([0.0]),
            json!([1.0]),
            json!([5e-10]),
            json!([0.99999999]),
            json!([0.25, 0.25]),
            json!([0.25, 0.25000005]),
            json!([-0.2]),
            json!([1.2]),
            json!(vec![0.5; 33]),
        ] {
            let mut bad = serde_json::to_value(&valid).unwrap();
            bad["steps"][1]["action"]["parameters"] = bad_params;
            let parsed: Batch = serde_json::from_value(bad).unwrap();
            assert_eq!(parsed.validate(0.001), Err("invalid_modeling_step"));
        }

        let mut replace_bad = valid.clone();
        replace_bad.steps[1].replace = Some("11111111-1111-4111-8111-111111111111".into());
        assert_eq!(replace_bad.validate(0.001), Err("invalid_replacement"));

        let mut downstream_bad = valid.clone();
        downstream_bad.steps.push(Step {
            id: "ext".into(),
            name: "Ext".into(),
            publish: true,
            replace: None,
            action: Action::Extrude {
                source: "sp".into(),
                distance: 2.0,
                direction: [0.0, 0.0, 1.0],
                solid: false,
            },
        });
        assert_eq!(
            downstream_bad.validate(0.001),
            Err("split_curve_reference_ambiguous")
        );

        let id1 = "11111111-1111-4111-8111-111111111111";
        let id2 = "22222222-2222-4222-8222-222222222222";
        let id3 = "33333333-3333-4333-8333-333333333333";
        let split_receipt = json!({
            "applied": true,
            "objects": [
                {"step": "sp", "piece_index": 0, "piece_count": 3, "object_id": id1, "valid": true,
                 "type": "NurbsCurve", "degree": 3, "closed": false, "solid": false,
                 "length": 2.5, "source_length": 10.0, "source_closed": false, "bounds": [[0,0,0],[2,3,0]]},
                {"step": "sp", "piece_index": 1, "piece_count": 3, "object_id": id2, "valid": true,
                 "type": "NurbsCurve", "degree": 3, "closed": false, "solid": false,
                 "length": 5.0, "source_length": 10.0, "source_closed": false, "bounds": [[2,2,0],[5,3,0]]},
                {"step": "sp", "piece_index": 2, "piece_count": 3, "object_id": id3, "valid": true,
                 "type": "NurbsCurve", "degree": 3, "closed": false, "solid": false,
                 "length": 2.5, "source_length": 10.0, "source_closed": false, "bounds": [[5,0,0],[8,2,0]]}
            ]
        });
        assert_eq!(valid.check_output(&split_receipt, 0.001), Ok(()));

        let mut gate = Gate::default();
        gate.set_mode(Mode::Build).unwrap();
        let staged = gate
            .stage(owner(), "sp1".into(), valid.clone(), context())
            .unwrap();
        let ticket: Ticket = serde_json::from_value(staged["ticket"].clone()).unwrap();
        gate.consume(&ticket, &context()).unwrap();
        assert!(
            gate.publication(&ticket, split_receipt.clone(), false)
                .is_ok()
        );

        let mut wrong_len = split_receipt.clone();
        wrong_len["objects"][2]["length"] = json!(1.0);
        assert_eq!(
            valid.check_output(&wrong_len, 0.001),
            Err("modeling_curve_unverified")
        );

        let mut mismatched_source_len = split_receipt.clone();
        mismatched_source_len["objects"][1]["source_length"] = json!(12.0);
        assert_eq!(
            valid.check_output(&mismatched_source_len, 0.001),
            Err("modeling_curve_unverified")
        );

        let mut polyline_piece = split_receipt;
        polyline_piece["objects"][1]["type"] = json!("PolylineCurve");
        assert_eq!(
            valid.check_output(&polyline_piece, 0.001),
            Err("modeling_curve_unverified")
        );

        // Open curve with 1 cut cannot return 1 unsplit piece.
        let single_open: Batch = serde_json::from_value(json!({
            "label": "split-open-one",
            "steps": [
                {"id": "c", "name": "C", "publish": false, "replace": null,
                 "action": {"op": "curve", "points": [[0,0,0],[2,3,0],[5,2,0],[8,0,0]], "closed": false}},
                {"id": "sp", "name": "Sp", "publish": true, "replace": null,
                 "action": {"op": "split_curve", "source": "c", "parameters": [0.5]}}
            ]
        }))
        .unwrap();
        let unsplit_receipt = json!({
            "applied": true,
            "objects": [{
                "step": "sp", "piece_index": 0, "piece_count": 1, "object_id": id1, "valid": true,
                "type": "NurbsCurve", "degree": 3, "closed": false, "solid": false,
                "length": 10.0, "source_length": 10.0, "source_closed": false, "bounds": [[0,0,0],[8,3,0]]
            }]
        });
        assert_eq!(
            single_open.check_output(&unsplit_receipt, 0.001),
            Err("modeling_curve_unverified")
        );

        // Closed circle with 1 cut accepts 1 piece ONLY with seam_opened == true.
        let single_closed: Batch = serde_json::from_value(json!({
            "label": "split-circle-one",
            "steps": [
                {"id": "c", "name": "C", "publish": false, "replace": null,
                 "action": {"op": "circle", "center": [0, 0, 0], "radius": 5}},
                {"id": "sp", "name": "Sp", "publish": true, "replace": null,
                 "action": {"op": "split_curve", "source": "c", "parameters": [0.5]}}
            ]
        }))
        .unwrap();
        let mut opened_receipt = json!({
            "applied": true,
            "objects": [{
                "step": "sp", "piece_index": 0, "piece_count": 1, "object_id": id1, "valid": true,
                "type": "PolyCurve", "degree": 2, "closed": true, "solid": false,
                "length": 31.4159265, "source_length": 31.4159265, "source_closed": true,
                "seam_opened": true, "bounds": [[-5,-5,0],[5,5,0]]
            }]
        });
        assert_eq!(single_closed.check_output(&opened_receipt, 0.001), Ok(()));
        opened_receipt["objects"][0]["seam_opened"] = json!(false);
        assert_eq!(
            single_closed.check_output(&opened_receipt, 0.001),
            Err("modeling_curve_unverified")
        );

        // Receipt budget guard accepts normal receipts and rejects >48 KiB receipts.
        assert_eq!(check_receipt_budget(&opened_receipt), Ok(()));
        let huge = json!({"objects": vec!["x".repeat(1000); 60]});
        assert_eq!(check_receipt_budget(&huge), Err("modeling_receipt_budget"));
    }

    #[test]
    fn trim_curve_schema_validation_and_receipt_checks() {
        let schema_json = schema().to_string();
        assert!(schema_json.contains("\"trim_curve\""));

        let valid: Batch = serde_json::from_value(json!({
            "label": "trim-circle",
            "steps": [
                {"id": "c", "name": "C", "publish": false, "replace": null,
                 "action": {"op": "circle", "center": [0, 0, 0], "radius": 5}},
                {"id": "cut", "name": "Cut", "publish": false, "replace": null,
                 "action": {"op": "nurbs", "degree": 2, "closed": false,
                            "points": [[-10, 0, 0, 1], [0, 0, 0, 1], [10, 0, 0, 1]],
                            "knots": [0, 0, 1, 1]}},
                {"id": "tr", "name": "Tr", "publish": true, "replace": null,
                 "action": {"op": "trim_curve", "source": "c", "cutter": "cut", "keep_point": [0, 5, 0]}}
            ]
        }))
        .unwrap();
        assert_eq!(valid.validate(0.001), Ok(()));
        assert_eq!(valid.steps[2].action.references(), vec!["c", "cut"]);

        let mut self_trim = valid.clone();
        self_trim.steps[2].action = Action::TrimCurve {
            source: "c".into(),
            cutter: "c".into(),
            keep_point: [0.0, 5.0, 0.0],
        };
        assert_eq!(self_trim.validate(0.001), Err("invalid_modeling_step"));

        let mut missing_cutter = valid.clone();
        missing_cutter.steps[2].action = Action::TrimCurve {
            source: "c".into(),
            cutter: "missing".into(),
            keep_point: [0.0, 5.0, 0.0],
        };
        assert_eq!(
            missing_cutter.validate(0.001),
            Err("unresolved_modeling_reference")
        );

        let out_id = "11111111-1111-4111-8111-111111111111";
        let trim_receipt = json!({
            "applied": true,
            "objects": [{
                "step": "tr",
                "object_id": out_id,
                "valid": true,
                "type": "NurbsCurve",
                "degree": 2,
                "closed": false,
                "planar": true,
                "solid": false,
                "bounds": [[-5.0, 0.0, 0.0], [5.0, 5.0, 0.0]]
            }]
        });
        assert_eq!(valid.check_output(&trim_receipt, 0.001), Ok(()));

        let mut polyline_trim = trim_receipt;
        polyline_trim["objects"][0]["type"] = json!("PolylineCurve");
        assert_eq!(
            valid.check_output(&polyline_trim, 0.001),
            Err("modeling_curve_unverified")
        );
    }
}
