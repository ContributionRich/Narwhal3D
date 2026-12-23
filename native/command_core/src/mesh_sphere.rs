//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshSphere` (#1223): a mesh sphere from a centre and a radius, with typed
//! vertical (latitude band) and around (longitude) counts. The session collects
//! centre, radius and the two counts; the validated request's exact mesh is
//! built by `narwhal_pure_core::mesh_sphere` (every vertex on the typed
//! sphere), never from a display tessellation.

use crate::protocol::{Arg, CPlane, Descriptor, Protocol, StepKind};
use narwhal_pure_core::mesh_sphere::{mesh_sphere, MeshSphere as MeshSphereData};
use std::sync::{Arc, OnceLock};

/// Validated `MeshSphere` effect request: centre, the active CPlane frame at
/// the finishing input, the radius and the vertical/around counts.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshSphereRequest {
    pub center: [f64; 3],
    pub x: [f64; 3],
    pub y: [f64; 3],
    pub z: [f64; 3],
    pub radius: f64,
    pub vertical_count: u32,
    pub around_count: u32,
}

impl MeshSphereRequest {
    /// `nc_session_effect_points`: `{center, x, y, z, {radius, vertical, around}}`.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        vec![
            self.center,
            self.x,
            self.y,
            self.z,
            [
                self.radius,
                f64::from(self.vertical_count),
                f64::from(self.around_count),
            ],
        ]
    }

    /// The exact mesh (shared vertices, outward faces) for this request.
    pub fn mesh(&self) -> Result<MeshSphereData, String> {
        mesh_sphere(
            self.center,
            self.x,
            self.y,
            self.z,
            self.radius,
            self.vertical_count,
            self.around_count,
        )
        .map_err(|e| e.reason())
    }
}

/// Descriptor for `MeshSphere`: centre point, radius, then the two counts.
pub fn descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        Arc::new(Descriptor {
            name: "MeshSphere".into(),
            steps: vec![
                ("Center of mesh sphere:".into(), StepKind::Point),
                ("Radius:".into(), StepKind::Distance),
                ("Vertical count:".into(), StepKind::Number),
                ("Around count:".into(), StepKind::Number),
            ],
            variable_points: false,
            options: Vec::new(),
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        })
    })
    .clone()
}

fn count_arg(protocol: &Protocol, index: usize, what: &str) -> Result<u32, String> {
    let value = match protocol.args.get(index) {
        Some(Arg::Number(v)) => *v,
        _ => return Err(format!("MeshSphere: {what} was not given")),
    };
    if !value.is_finite() || value.fract() != 0.0 {
        return Err(format!("MeshSphere: {what} must be a whole number"));
    }
    if value < 0.0 || value > f64::from(u32::MAX) {
        return Err(format!("MeshSphere: {what} is out of range"));
    }
    Ok(value as u32)
}

/// Build the validated `MeshSphere` request from the collected protocol args
/// and the active CPlane frame. A zero radius and counts that cannot form a
/// closed sphere are refused by name.
pub fn build_request(protocol: &Protocol, cplane: &CPlane) -> Result<MeshSphereRequest, String> {
    let center = match protocol.args.first() {
        Some(Arg::Point(p)) if p.iter().all(|v| v.is_finite()) => *p,
        _ => return Err("MeshSphere: pick a centre first".into()),
    };
    let radius = match protocol.args.get(1) {
        Some(Arg::Number(v)) => *v,
        _ => return Err("MeshSphere: the radius was not given".into()),
    };
    if !radius.is_finite() {
        return Err("MeshSphere: the radius is not finite".into());
    }
    if radius == 0.0 {
        return Err("MeshSphere: radius must be positive (got 0)".into());
    }
    if radius < 0.0 {
        return Err("MeshSphere: radius must be positive".into());
    }
    let vertical_count = count_arg(protocol, 2, "vertical count")?;
    let around_count = count_arg(protocol, 3, "around count")?;
    let request = MeshSphereRequest {
        center,
        x: cplane.x,
        y: cplane.y,
        z: cplane.z,
        radius,
        vertical_count,
        around_count,
    };
    // Refuse here, by name, what the generator refuses: too few bands/around
    // or a count product past the limit. The host rebuilds the same mesh.
    request.mesh()?;
    Ok(request)
}
