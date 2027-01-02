//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshEllipsoid` (#1486) and `MeshTruncatedCone` (#1487): the sessions collect the
//! points, lengths and the vertical / around counts; the validated request's exact mesh is
//! built by `narwhal_pure_core::mesh_quadrics` (every vertex on the typed quadric), never
//! from a display tessellation.
//!
//! OURS (intended, reported): only these construction modes -- MeshEllipsoid from the
//! centre and the ends of its first two axes and the length of the third; MeshTruncatedCone
//! from the base centre, base radius, the top (a picked centre, or a typed height along the
//! CPlane Z: DirectionConstraint=Vertical) and top radius, with the `Solid`,
//! `VerticalFaces` and `AroundFaces` options (OURS defaults 10 and 10, as MeshCone). The
//! other modes, DirectionConstraint, CapFaceStyle (the caps are triangle fans) and Diameter
//! say "not implemented yet". The ellipsoid is closed; the truncated cone is closed unless
//! Solid=No.

use crate::protocol::{Arg, CPlane, Descriptor, OptionKind, OptionSpec, Protocol, StepKind, Value};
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
    /// Both ends capped (Solid=Yes).
    pub solid: bool,
}

impl MeshTruncatedConeRequest {
    /// `nc_session_effect_points`: `{base, top, x, {base_radius, top_radius, 0},
    /// {vertical, around, open}}` (`open` is 1 for Solid=No, else 0).
    pub fn rows(&self) -> Vec<[f64; 3]> {
        vec![
            self.base,
            self.top,
            self.x,
            [self.base_radius, self.top_radius, 0.0],
            [
                f64::from(self.vertical_count),
                f64::from(self.around_count),
                f64::from(u8::from(!self.solid)),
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
            self.solid,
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
        let mut d = descriptor_of(
            "MeshTruncatedCone",
            vec![
                ("Center of base:".into(), StepKind::Point),
                ("Radius:".into(), StepKind::Distance),
                // A typed number is the height along the CPlane Z (reference help: "Pick a
                // location or type a number to set the height").
                ("Center of top:".into(), StepKind::DistanceOrPoint),
                ("Radius of top:".into(), StepKind::Distance),
            ],
        );
        let opt = |name: &str, kind, default| OptionSpec {
            name: name.into(),
            kind,
            default,
        };
        d.options = vec![
            opt("DirectionConstraint", OptionKind::Mode, None),
            opt("Solid", OptionKind::Toggle, Some(Value::Bool(true))),
            opt(
                "VerticalFaces",
                OptionKind::NumberValue,
                Some(Value::Number(f64::from(DEFAULT_FACES))),
            ),
            opt(
                "AroundFaces",
                OptionKind::NumberValue,
                Some(Value::Number(f64::from(DEFAULT_FACES))),
            ),
            opt("CapFaceStyle", OptionKind::Mode, None),
            opt("Diameter", OptionKind::Mode, None),
        ];
        d.step_options = vec![vec![0, 1, 2, 3, 4], vec![5], vec![1, 2, 3], vec![5]];
        Arc::new(d)
    })
    .clone()
}

/// OURS: the default VerticalFaces and AroundFaces (MeshCone's).
pub const DEFAULT_FACES: u32 = 10;

/// A whole-number face-count option of at least `least`.
fn faces_option(protocol: &Protocol, name: &str, least: u32) -> Result<u32, String> {
    let v = match protocol.option_value(name) {
        Some(Value::Number(v)) => *v,
        _ => f64::from(DEFAULT_FACES),
    };
    if v.fract() != 0.0 || v < f64::from(least) || v > 10_000.0 {
        return Err(format!(
            "MeshTruncatedCone: {name} is a whole number from {least} to 10000"
        ));
    }
    Ok(v as u32)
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
    let base = point(protocol, 0, n, "base centre")?;
    // The top: a picked centre, or a typed height along the CPlane Z from the base.
    let top = match protocol.args.get(2) {
        Some(Arg::Number(h)) if h.is_finite() => std::array::from_fn(|i| base[i] + h * cplane.z[i]),
        _ => point(protocol, 2, n, "top centre")?,
    };
    let request = MeshTruncatedConeRequest {
        base,
        base_radius: length(protocol, 1, n, "radius")?,
        top,
        top_radius: length(protocol, 3, n, "top radius")?,
        x: cplane.x,
        vertical_count: faces_option(protocol, "VerticalFaces", 1)?,
        around_count: faces_option(protocol, "AroundFaces", 3)?,
        solid: !matches!(protocol.option_value("Solid"), Some(Value::Bool(false))),
    };
    request.mesh()?;
    Ok(request)
}
