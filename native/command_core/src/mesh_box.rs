//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshBox` (#1222): Box's base modes and height (the engine's Box family), with the
//! X, Y and Z face counts as options. The mesh is built by `narwhal_pure_core::mesh_box`.

use crate::protocol::{CPlane, Descriptor, OptionKind, OptionSpec, StepKind, Value};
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

/// The face-count options, in X, Y, Z order.
pub const COUNT_OPTIONS: [&str; 3] = ["XCount", "YCount", "ZCount"];

/// OURS: the count every option starts at before one is typed.
pub const DEFAULT_COUNT: f64 = 10.0;

/// Descriptor for `MeshBox`. Reference help: Box's base modes (Diagonal, Cube, 3Point,
/// EdgeMidpoint, Vertical, Center) at the first prompt, then the height (Enter uses the
/// width); the face counts are the XCount/YCount/ZCount options.
pub fn descriptor() -> Arc<Descriptor> {
    static DESC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DESC.get_or_init(|| {
        let mut options: Vec<OptionSpec> = [
            "Diagonal",
            "Cube",
            "3Point",
            "EdgeMidpoint",
            "Vertical",
            "Center",
        ]
        .map(|name| OptionSpec {
            name: name.into(),
            kind: OptionKind::Mode,
            default: None,
        })
        .into();
        options.extend(COUNT_OPTIONS.map(|name| OptionSpec {
            name: name.into(),
            kind: OptionKind::NumberValue,
            default: Some(Value::Number(DEFAULT_COUNT)),
        }));
        Arc::new(Descriptor {
            name: "MeshBox".into(),
            steps: vec![
                ("First corner of base:".into(), StepKind::Point),
                (
                    "Other corner of base or length:".into(),
                    StepKind::DistanceOrPoint,
                ),
                (
                    "Height. Press Enter to use width:".into(),
                    StepKind::Distance,
                ),
            ],
            variable_points: false,
            options,
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: vec![
                vec![0, 1, 2, 3, 4, 5, 6, 7, 8],
                vec![6, 7, 8],
                vec![6, 7, 8],
            ],
        })
    })
    .clone()
}

/// A typed face count: a whole number of at least 1.
pub fn count_value(v: f64, what: &str) -> Result<u32, String> {
    if !v.is_finite() || v.fract() != 0.0 {
        return Err(format!("MeshBox: {what} must be a whole number"));
    }
    if v < 1.0 {
        return Err(format!("MeshBox: {what} must be at least 1"));
    }
    if v > f64::from(u32::MAX) {
        return Err(format!("MeshBox: {what} is out of range"));
    }
    Ok(v as u32)
}

/// The validated request from two opposite base corners, a signed height along the
/// frame's normal (reference help: a negative height builds below the base) and the
/// counts. The base lies at the first corner's elevation in `plane`.
pub fn from_corners(
    c1: [f64; 3],
    c2: [f64; 3],
    height: f64,
    plane: &CPlane,
    counts: [u32; 3],
) -> Result<MeshBoxRequest, String> {
    let finite = |p: &[f64; 3]| p.iter().all(|v| v.is_finite());
    if !finite(&c1) || !finite(&c2) || !height.is_finite() {
        return Err("MeshBox: the box is not finite".into());
    }
    if height.abs() < 1e-12 {
        return Err("MeshBox: the height must not be zero".into());
    }
    let [u1, v1, _] = plane.from_world(c1);
    let [u2, v2, _] = plane.from_world(c2);
    let size = [(u2 - u1).abs(), (v2 - v1).abs(), height.abs()];
    if !(size[0] >= 1e-9 && size[1] >= 1e-9) {
        return Err("MeshBox: the base corners must differ in both directions".into());
    }
    let (du, dv, dw) = ((u2 - u1).min(0.0), (v2 - v1).min(0.0), height.min(0.0));
    let request = MeshBoxRequest {
        corner: std::array::from_fn(|i| {
            c1[i] + du * plane.x[i] + dv * plane.y[i] + dw * plane.z[i]
        }),
        x: plane.x,
        y: plane.y,
        z: plane.z,
        size,
        counts,
    };
    // Refuse here, by name, whatever the generator refuses.
    request.mesh()?;
    Ok(request)
}
