//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshEllipsoid` (#1486) and `MeshTruncatedCone` (#1487): the sessions collect the
//! points, lengths and the vertical / around counts; the validated request's exact mesh is
//! built by `narwhal_pure_core::mesh_quadrics` (every vertex on the typed quadric), never
//! from a display tessellation.
//!
//! OURS (intended, reported): only these construction modes -- MeshEllipsoid from the
//! centre and the ends of its first two axes and the length of the third; MeshTruncatedCone
//! from the base centre, base radius, top centre and top radius. The other modes and
//! CapFaceStyle are not implemented yet. Both meshes are closed.

use crate::protocol::{Arg, CPlane, Descriptor, Protocol, StepKind};
use narwhal_pure_core::mesh_quadrics::{mesh_ellipsoid, mesh_truncated_cone, QuadricMesh};
use std::sync::{Arc, OnceLock};

/// Validated `MeshEllipsoid` request.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshEllipsoidRequest {
    pub center: [f64; 3],
    /// The end of the first axis (a pole).
    pub first: [f64; 3],
    /// A point giving the second axis (its part perpendicular to the first).
    pub second: [f64; 3],
    pub third: f64,
    pub vertical_count: u32,
    pub around_count: u32,
}

impl MeshEllipsoidRequest {
    /// `nc_session_effect_points`: `{center, first, second, {third, vertical, around}}`.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        vec![
            self.center,
            self.first,
            self.second,
            [
                self.third,
                f64::from(self.vertical_count),
                f64::from(self.around_count),
            ],
        ]
    }

    pub fn mesh(&self) -> Result<QuadricMesh, String> {
        mesh_ellipsoid(
            self.center,
            self.first,
            self.second,
            self.third,
            self.vertical_count,
            self.around_count,
        )
        .map_err(|e| e.reason("MeshEllipsoid"))
    }
}

/// Validated `MeshTruncatedCone` request.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshTruncatedConeRequest {
    pub base: [f64; 3],
    pub top: [f64; 3],
    /// The active CPlane x axis: the direction of each ring's first vertex.
    pub x: [f64; 3],
    pub base_radius: f64,
    pub top_radius: f64,
    pub vertical_count: u32,
    pub around_count: u32,
}

impl MeshTruncatedConeRequest {
    /// `nc_session_effect_points`: `{base, top, x, {base_radius, top_radius, 0},
    /// {vertical, around, 0}}`.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        vec![
            self.base,
            self.top,
            self.x,
            [self.base_radius, self.top_radius, 0.0],
            [
                f64::from(self.vertical_count),
                f64::from(self.around_count),
                0.0,
            ],
        ]
    }

    pub fn mesh(&self) -> Result<QuadricMesh, String> {
        mesh_truncated_cone(
            self.base,
            self.top,
            self.x,
            self.base_radius,
            self.top_radius,
            self.vertical_count,
            self.around_count,
        )
        .map_err(|e| e.reason("MeshTruncatedCone"))
    }
}

fn descriptor_of(name: &str, steps: Vec<(String, StepKind)>) -> Descriptor {
    Descriptor {
        name: name.into(),
        steps,
        variable_points: false,
        options: Vec::new(),
        preselect_names: 0,
        cancel_on_empty_set: false,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    }
}

/// Descriptor for `MeshEllipsoid`.
pub fn ellipsoid_descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        Arc::new(descriptor_of(
            "MeshEllipsoid",
            vec![
                ("Center of mesh ellipsoid:".into(), StepKind::Point),
                ("End of first axis:".into(), StepKind::Point),
                ("End of second axis:".into(), StepKind::Point),
                ("End of third axis:".into(), StepKind::DistanceOrPoint),
                ("Vertical count:".into(), StepKind::Number),
                ("Around count:".into(), StepKind::Number),
            ],
        ))
    })
    .clone()
}

/// Descriptor for `MeshTruncatedCone`.
pub fn truncated_cone_descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        Arc::new(descriptor_of(
            "MeshTruncatedCone",
            vec![
                ("Center of base:".into(), StepKind::Point),
                ("Radius:".into(), StepKind::Distance),
                ("Center of top:".into(), StepKind::Point),
                ("Radius of top:".into(), StepKind::Distance),
                ("Vertical count:".into(), StepKind::Number),
                ("Around count:".into(), StepKind::Number),
            ],
        ))
    })
    .clone()
}

fn point(protocol: &Protocol, index: usize, name: &str, what: &str) -> Result<[f64; 3], String> {
    match protocol.args.get(index) {
        Some(Arg::Point(p)) if p.iter().all(|v| v.is_finite()) => Ok(*p),
        _ => Err(format!("{name}: pick the {what} first")),
    }
}

fn length(protocol: &Protocol, index: usize, name: &str, what: &str) -> Result<f64, String> {
    match protocol.args.get(index) {
        Some(Arg::Number(v)) if v.is_finite() => Ok(*v),
        Some(Arg::Number(_)) => Err(format!("{name}: the {what} is not finite")),
        _ => Err(format!("{name}: the {what} was not given")),
    }
}

fn count(protocol: &Protocol, index: usize, name: &str, what: &str) -> Result<u32, String> {
    let v = length(protocol, index, name, what)?;
    if v.fract() != 0.0 {
        return Err(format!("{name}: {what} must be a whole number"));
    }
    if v < 0.0 || v > f64::from(u32::MAX) {
        return Err(format!("{name}: {what} is out of range"));
    }
    Ok(v as u32)
}

/// The third semi-axis: a typed length, or the distance from the centre to a picked point.
fn third_axis(protocol: &Protocol) -> Result<f64, String> {
    match (protocol.args.first(), protocol.args.get(3)) {
        (Some(Arg::Point(c)), Some(Arg::Point(p))) => Ok(crate::text::dist(*c, *p)),
        _ => length(protocol, 3, "MeshEllipsoid", "third axis"),
    }
}

/// The validated `MeshEllipsoid` request; what the generator refuses is refused here by
/// name.
pub fn build_ellipsoid_request(protocol: &Protocol) -> Result<MeshEllipsoidRequest, String> {
    let n = "MeshEllipsoid";
    let request = MeshEllipsoidRequest {
        center: point(protocol, 0, n, "centre")?,
        first: point(protocol, 1, n, "end of the first axis")?,
        second: point(protocol, 2, n, "end of the second axis")?,
        third: third_axis(protocol)?,
        vertical_count: count(protocol, 4, n, "vertical count")?,
        around_count: count(protocol, 5, n, "around count")?,
    };
    request.mesh()?;
    Ok(request)
}

/// The validated `MeshTruncatedCone` request in the active CPlane.
pub fn build_truncated_cone_request(
    protocol: &Protocol,
    cplane: &CPlane,
) -> Result<MeshTruncatedConeRequest, String> {
    let n = "MeshTruncatedCone";
    let request = MeshTruncatedConeRequest {
        base: point(protocol, 0, n, "base centre")?,
        base_radius: length(protocol, 1, n, "radius")?,
        top: point(protocol, 2, n, "top centre")?,
        top_radius: length(protocol, 3, n, "top radius")?,
        x: cplane.x,
        vertical_count: count(protocol, 4, n, "vertical count")?,
        around_count: count(protocol, 5, n, "around count")?,
    };
    request.mesh()?;
    Ok(request)
}
