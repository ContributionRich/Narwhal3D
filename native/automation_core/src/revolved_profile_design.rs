//! OURS: meridian-to-NURBS/revolve design compiler.
//! Compiles a degree-3 meridian control polygon in radius/height coordinates,
//! with weights, knots, axis frame and sweep, into exact Nurbs + Revolve steps.
//! No kernel, filesystem, provider or host calls. Authority enters only through
//! trusted-host mode/decision calls, never model text.
//!
//! The meridian defines a rational cubic profile profile(r, height) that is
//! revolved around a specified axis to produce a vessel surface or solid.
//! Caller-specified open/solid intent is honoured; closed-volume profiles that
//! cannot prove solidity are refused by name rather than given invented caps.

use crate::modeling::{Action, Batch, Step};

/// A single meridian control point in radius/height coordinates with a weight.
type MeridianControl = ([f64; 2], f64); // ((radius, height), weight)

/// Compile a meridian design into a batch of NURBS + Revolve steps.
///
/// The meridian is defined by:
/// - `degree`: the NURBS degree (must be 3 for cubic, currently enforced)
/// - `controls`: degree+1 control points as (radius, height) pairs with weights
/// - `knots`: the NURBS knot vector, length = point_count + degree - 1
/// - `axis_start`, `axis_end`: the revolution axis start and end points
/// - `start_degrees`, `end_degrees`: sweep angle in degrees
/// - `solid`: whether the revolved result should be a solid (closed volume)
///
/// The returned batch contains:
/// 1. An `Action::Nurbs` step representing the meridian profile curve
/// 2. An `Action::Revolve` step revolving the profile around the specified axis
///
/// Validation enforced:
/// - Control point count must be exactly degree+1 (4 for cubic)
/// - Knot vector length must match point_count + degree - 1
/// - Knots must be non-decreasing with valid domain boundaries
/// - No negative radius values in meridian controls
/// - Axis must not be zero-length (start != end)
/// - If `solid=true` and the profile start/end radii differ, refuse by name
///   (open profile cannot form a solid without caps that cannot be proven)
/// - Nonunit weights are passed through to the NURBS homogeneous controls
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

    // Must have exactly degree+1 = 4 control points for cubic
    if point_count != 4 {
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
    let axis_dir: [f64; 3] = [axis_end[0] - axis_start[0],
                               axis_end[1] - axis_start[1],
                               axis_end[2] - axis_start[2]];
    let axis_nonzero = axis_dir.iter().map(|x| x * x).sum::<f64>() > 1e-18;
    if !axis_nonzero {
        return Err("zero_axis");
    }

    // Also check each coord is bounded (abs <= 1e6)
    let axis_bounded = axis_dir.iter().all(|x| *x >= -1e6 && *x <= 1e6);
    if !axis_bounded {
        return Err("zero_axis");
    }

    // If solid=true and start/end radii differ, open profile cannot form solid
    // without unproven caps - refuse by name
    if solid {
        let start_radius = controls[0].0[0];
        let end_radius = controls[point_count - 1].0[0];
        if (start_radius - end_radius).abs() > 1e-9 {
            return Err("open_profile_refuses_solid");
        }
    }

    // Convert meridian (radius, height) controls to 3D homogeneous NURBS controls.
    // For a revolution around the specified axis, we place the meridian in the plane
    // containing the axis and the radial direction. The simplest and most common case
    // is a Z-axis revolution where the meridian lies in the XZ plane (y=0).
    // Each (r, h) control with weight w maps to homogeneous [r*w, 0, h*w, w],
    // so that nonunit weights scale the Cartesian components as specified:
    //   nonunit weight 2 must produce [2*x, 2*y, 2*z, 2] for that control.
    let points: Vec<[f64; 4]> = controls
        .iter()
        .map(|ctrl| {
            let (coord_pair, weight) = *ctrl;
            let [r, h] = coord_pair;
            [r * weight, 0.0, h * weight, weight]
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
            closed: false,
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