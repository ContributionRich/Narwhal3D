//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshBox` (#1222): two opposite base corners, a height, then the X, Y and Z
//! face counts. The mesh is built by `narwhal_pure_core::mesh_box`.

use crate::protocol::{Arg, CPlane, Descriptor, Protocol, StepKind};
use narwhal_pure_core::mesh_box::{mesh_box, MeshBox};
use std::sync::{Arc, OnceLock};

/// Validated `MeshBox` effect request in the active CPlane frame.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshBoxRequest {
    /// The lowest corner in the frame; the box extends `size` along x, y, z.
    pub corner: [f64; 3],
    pub x: [f64; 3],
    pub y: [f64; 3],
    pub z: [f64; 3],
    pub size: [f64; 3],
    pub counts: [u32; 3],
}

impl MeshBoxRequest {
    /// `nc_session_effect_points`: `{corner, x, y, z, size, counts}`.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        vec![
            self.corner,
            self.x,
            self.y,
            self.z,
            self.size,
            self.counts.map(f64::from),
        ]
    }

    pub fn mesh(&self) -> Result<MeshBox, String> {
        mesh_box(self.corner, self.x, self.y, self.z, self.size, self.counts)
            .map_err(|e| e.reason())
    }
}

/// Descriptor for `MeshBox`.
pub fn descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        Arc::new(Descriptor {
            name: "MeshBox".into(),
            steps: vec![
                ("First corner of mesh box:".into(), StepKind::Point),
                ("Other corner of base:".into(), StepKind::Point),
                ("Height:".into(), StepKind::DistanceOrPoint),
                ("X count:".into(), StepKind::Number),
                ("Y count:".into(), StepKind::Number),
                ("Z count:".into(), StepKind::Number),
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

fn count_arg(protocol: &Protocol, index: usize, axis: &str) -> Result<u32, String> {
    let Some(Arg::Number(v)) = protocol.args.get(index) else {
        return Err(format!("MeshBox: {axis} count was not given"));
    };
    if v.fract() != 0.0 {
        return Err(format!("MeshBox: {axis} count must be a whole number"));
    }
    if *v < 1.0 {
        return Err(format!("MeshBox: {axis} count must be at least 1"));
    }
    if *v > f64::from(u32::MAX) {
        return Err(format!("MeshBox: {axis} count is out of range"));
    }
    Ok(*v as u32)
}

/// Build the validated request from the collected args and the active CPlane.
/// The base lies at the first corner's elevation; a picked height point is
/// measured from there along the CPlane normal.
pub fn build_request(protocol: &Protocol, cplane: &CPlane) -> Result<MeshBoxRequest, String> {
    let (Some(Arg::Point(c1)), Some(Arg::Point(c2))) =
        (protocol.args.first(), protocol.args.get(1))
    else {
        return Err("MeshBox: pick both base corners first".into());
    };
    let [u1, v1, w1] = cplane.from_world(*c1);
    let [u2, v2, _] = cplane.from_world(*c2);
    let height = match protocol.args.get(2) {
        Some(Arg::Number(h)) => *h,
        Some(Arg::Point(p)) => cplane.from_world(*p)[2] - w1,
        _ => return Err("MeshBox: the height was not given".into()),
    };
    if !c1.iter().chain(c2).all(|v| v.is_finite()) || !height.is_finite() {
        return Err("MeshBox: the box is not finite".into());
    }
    if height <= 0.0 {
        return Err("MeshBox: height must be positive".into());
    }
    let size = [(u2 - u1).abs(), (v2 - v1).abs(), height];
    if size[0] < 1e-9 || size[1] < 1e-9 {
        return Err("MeshBox: the base corners must differ in both directions".into());
    }
    let (du, dv) = ((u2 - u1).min(0.0), (v2 - v1).min(0.0));
    let request = MeshBoxRequest {
        corner: std::array::from_fn(|i| c1[i] + du * cplane.x[i] + dv * cplane.y[i]),
        x: cplane.x,
        y: cplane.y,
        z: cplane.z,
        size,
        counts: [
            count_arg(protocol, 3, "X")?,
            count_arg(protocol, 4, "Y")?,
            count_arg(protocol, 5, "Z")?,
        ],
    };
    // Refuse here, by name, whatever the generator refuses.
    request.mesh()?;
    Ok(request)
}
