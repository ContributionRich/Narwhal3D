//! OURS: meridian-to-NURBS/revolve design compiler.
//! Compiles a degree-3 meridian control polygon in radius/height coordinates,
//! with weights, knots, axis frame and sweep, into exact Nurbs + Revolve steps.
//! No kernel, filesystem, provider or host calls. Authority enters only through
//! trusted-host mode/decision calls, never model text.
//!
//! The meridian defines a rational cubic profile profile(r, height) that is
//! revolved around a specified axis to produce a vessel surface or solid.
//! Caller-specified open/solid intent is honoured. An open profile requested as
//! a solid is refused by name; a closed profile only carries solid intent, and
//! the exact kernel must still prove airtightness/volume. This compiler never
//! infers a closed volume from endpoint radii alone.

use crate::modeling::{Action, Batch, Step};

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalized(v: [f64; 3]) -> Option<[f64; 3]> {
    let length = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    if length <= 1e-12 {
        None
    } else {
        Some(v.map(|x| x / length))
    }
}

/// A single meridian control point in radius/height coordinates with a weight.
type MeridianControl = ([f64; 2], f64); // ((radius, height), weight)

/// Compile a meridian design into a batch of NURBS + Revolve steps.
///
/// The meridian is defined by:
/// - `degree`: the NURBS degree (must be 3 for cubic, currently enforced)
/// - `controls`: 4..=64 control points as (radius, height) pairs with weights
/// - `knots`: the NURBS knot vector, SDK-shortened length = point_count + degree - 1
/// - `axis_start`, `axis_end`: the revolution axis start and end points
/// - `start_degrees`, `end_degrees`: sweep angle in degrees
/// - `solid`: whether the revolved result should be a solid (closed volume)
///
/// The returned batch contains:
/// 1. An `Action::Nurbs` step representing the meridian profile curve
/// 2. An `Action::Revolve` step revolving the profile around the specified axis
///
/// Validation enforced:
/// - Control point count must be 4..=64 for cubic
/// - Knot vector length must match point_count + degree - 1
/// - Knots must be non-decreasing with valid domain boundaries
/// - No negative radius values in meridian controls
/// - Axis must not be zero-length (start != end)
/// - If `solid=true` and the meridian endpoints do not coincide, refuse as an
///   open profile. Matching endpoint radii alone do not prove a closed volume;
///   even a closed profile only forwards solid intent, which the exact kernel
///   must validate as an airtight solid.
/// - Nonunit weights are passed through to the NURBS homogeneous controls
// Preserve the original helper API; production requests use the typed MeridianDesign.
#[allow(clippy::too_many_arguments)]
pub fn compile_meridian_design(
    degree: usize,
    controls: &[MeridianControl],
    knots: &[f64],
    axis_start: [f64; 3],
    axis_end: [f64; 3],
    start_degrees: f64,
    end_degrees: f64,
    solid: bool,
) -> Result<Batch, &'static str> {
    let point_count = controls.len();

    // Degree must be 3 (cubic) - this is the supported degree for meridian designs
    if degree != 3 {
        return Err("unsupported_degree");
    }

    // Bounded cubic profile; multiple spans permit smooth closed meridians.
    if !(4..=64).contains(&point_count) {
        return Err("invalid_control_point_count");
    }

    // Knot vector length must be point_count + degree - 1 = 4 + 3 - 1 = 6
    if knots.len() != point_count + degree - 1 {
        return Err("invalid_knot_vector_length");
    }

    // Knots must be non-decreasing
    if !knots.windows(2).all(|k| k[0] <= k[1]) {
        return Err("knots_not_non_decreasing");
    }

    // Knot domain boundary: knots[degree-1] < knots[point_count-1]
    // i.e. knots[2] < knots[3] for cubic with 4 points
    if knots[degree - 1] >= knots[point_count - 1] {
        return Err("invalid_knot_domain_boundary");
    }

    // No negative radius in any meridian control
    for ctrl in controls {
        if ctrl.0[0] < 0.0 {
            return Err("negative_radius");
        }
    }

    // Axis must not be zero-length: direction check (non-zero vector)
    let axis_dir: [f64; 3] = [
        axis_end[0] - axis_start[0],
        axis_end[1] - axis_start[1],
        axis_end[2] - axis_start[2],
    ];
    let axis_nonzero = axis_dir.iter().map(|x| x * x).sum::<f64>() > 1e-18;
    if !axis_nonzero {
        return Err("zero_axis");
    }

    // Also check each coord is bounded (abs <= 1e6)
    let axis_bounded = axis_dir.iter().all(|x| *x >= -1e6 && *x <= 1e6);
    if !axis_bounded {
        return Err("zero_axis");
    }

    // Build a deterministic radial/axial frame around the supplied axis so the
    // meridian is positioned relative to that axis rather than the world XZ
    // plane. The axial direction is the normalized axis; the radial direction
    // is perpendicular to it and chosen deterministically:
    // - prefer world Y as the reference, giving world X radial for a +Z axis
    //   (preserving the common origin-Z behaviour),
    // - fall back to world X when the axis is parallel to Y.
    let axial = normalized(axis_dir).ok_or("zero_axis")?;
    let reference = if axial[1].abs() < 1.0 - 1e-9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let radial = normalized(cross(reference, axial)).ok_or("zero_axis")?;

    // If solid=true and the meridian endpoints do not coincide, the profile is
    // open and cannot prove a closed volume. Equal endpoint radii alone are not
    // sufficient (an open tube has equal radii), so compare both radius and
    // height. A closed profile still only forwards solid intent; the exact
    // kernel remains responsible for airtightness and volume validation.
    if solid {
        let start = controls[0].0;
        let end = controls[point_count - 1].0;
        let closed = (start[0] - end[0]).abs() <= 1e-9 && (start[1] - end[1]).abs() <= 1e-9;
        if !closed {
            return Err("open_profile_refuses_solid");
        }
    }

    // Convert meridian (radius, height) controls to world Cartesian points in
    // the axis frame, then to homogeneous NURBS controls. A control (r, h) is
    // placed radius r from the axis and height h along it starting at
    // axis_start:
    //   world = axis_start + r * radial + h * axial
    // Each control with weight w maps to homogeneous [x*w, y*w, z*w, w].
    let points: Vec<[f64; 4]> = controls
        .iter()
        .map(|ctrl| {
            let (coord_pair, weight) = *ctrl;
            let [r, h] = coord_pair;
            let x = axis_start[0] + r * radial[0] + h * axial[0];
            let y = axis_start[1] + r * radial[1] + h * axial[1];
            let z = axis_start[2] + r * radial[2] + h * axial[2];
            [x * weight, y * weight, z * weight, weight]
        })
        .collect();

    // Create the Nurbs step - the meridian profile curve
    let nurbs_step = Step {
        id: "meridian_profile".into(),
        name: "Meridian Profile".into(),
        publish: true,
        replace: None,
        action: Action::Nurbs {
            degree,
            points: points.clone(),
            knots: knots.to_vec(),
            closed: controls
                .first()
                .zip(controls.last())
                .is_some_and(|(a, b)| a.0 == b.0),
        },
    };

    // Create the Revolve step - revolve the profile around the axis
    let revolve_step = Step {
        id: "revolved_vessel".into(),
        name: "Revolved Vessel".into(),
        publish: true,
        replace: None,
        action: Action::Revolve {
            source: "meridian_profile".into(),
            axis_start,
            axis_end,
            start_degrees,
            end_degrees,
            solid,
        },
    };

    Ok(Batch {
        label: "revolved_profile_design".into(),
        steps: vec![nurbs_step, revolve_step],
    })
}

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const TOOL_NAME: &str = "narwhal_revolved_profile_design";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MeridianDesign {
    pub degree: usize,
    pub controls: Vec<MeridianControl>,
    pub knots: Vec<f64>,
    pub axis_start: [f64; 3],
    pub axis_end: [f64; 3],
    pub start_degrees: f64,
    pub end_degrees: f64,
    pub solid: bool,
}
impl MeridianDesign {
    pub fn compile(&self, tolerance: f64) -> Result<Batch, &'static str> {
        if !tolerance.is_finite() || tolerance < 0.0 {
            return Err("invalid_tolerance");
        }
        let batch = compile_meridian_design(
            self.degree,
            &self.controls,
            &self.knots,
            self.axis_start,
            self.axis_end,
            self.start_degrees,
            self.end_degrees,
            self.solid,
        )?;
        batch.validate(tolerance)?;
        Ok(batch)
    }
    pub fn derivation(&self) -> Value {
        json!({"compiler":"revolved_profile_design_v1","specification":self,
            "geometry_authority":"exact_kernel_required","approximation":false})
    }
}
pub fn parse(args: &serde_json::Map<String, Value>) -> Result<MeridianDesign, &'static str> {
    serde_json::from_value(Value::Object(args.clone())).map_err(|_| "invalid_meridian_design")
}
pub fn definition() -> crate::provider::ToolDefinition {
    let number = json!({"type":"number"});
    let pair = json!({"type":"array","minItems":2,"maxItems":2,"items":number});
    let axis = json!({"type":"array","minItems":3,"maxItems":3,"items":number});
    crate::provider::ToolDefinition {name:TOOL_NAME.into(),
        description:"Compile dimensioned cubic meridian controls [[radius,height],weight] into an exact NURBS profile and revolution around the supplied axis. 4-64 controls, SDK-shortened knots. Solid intent requires a closed profile and actual kernel airtightness; no primitive substitution or mesh geometry. Existing Review/Build authority applies.".into(),
        parameters:json!({"type":"object","additionalProperties":false,
            "required":["degree","controls","knots","axis_start","axis_end","start_degrees","end_degrees","solid"],
            "properties":{"degree":{"type":"integer","enum":[3]},
                "controls":{"type":"array","minItems":4,"maxItems":64,"items":{"type":"array","minItems":2,"maxItems":2,"prefixItems":[pair,number]}},
                "knots":{"type":"array","maxItems":66,"items":number},
                "axis_start":axis,"axis_end":axis,"start_degrees":number,"end_degrees":number,"solid":{"type":"boolean"}}})}
}

pub fn mcp_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["request_id","design"],
        "properties":{"request_id":{"type":"string","maxLength":96},"design":definition().parameters}})
}
pub fn validate_mcp(args: &serde_json::Map<String, Value>) -> Result<(), &'static str> {
    if args.len() != 2
        || !args
            .get("request_id")
            .and_then(Value::as_str)
            .is_some_and(|id| {
                !id.is_empty()
                    && id.len() <= 96
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            })
    {
        return Err("invalid_arguments");
    }
    let design: MeridianDesign =
        serde_json::from_value(args.get("design").cloned().ok_or("invalid_arguments")?)
            .map_err(|_| "invalid_meridian_design")?;
    design.compile(0.0).map(|_| ())
}
