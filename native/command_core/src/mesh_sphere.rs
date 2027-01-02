//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshSphere` (#1223): a mesh sphere built with Sphere's construction modes (the
//! primitives machine), in the reference help's Style=UV, Quads or Triangles. The counts
//! are options; the validated request's exact mesh is
//! built by `narwhal_pure_core::mesh_sphere` (every vertex on the typed
//! sphere), never from a display tessellation.

use crate::protocol::{OptionKind, OptionSpec, Protocol, Value};
use narwhal_pure_core::mesh_sphere::{
    mesh_icosphere, mesh_quad_sphere, mesh_sphere, MeshSphere as MeshSphereData, SphereStyle,
};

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
    pub style: SphereStyle,
    /// Quads and Triangles only.
    pub subdivisions: u32,
}

impl MeshSphereRequest {
    /// `nc_session_effect_points`: `{center, x, y, z, {radius, vertical, around},
    /// {style (0 UV, 1 Quads, 2 Triangles), subdivisions, 0}}`.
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
            [
                match self.style {
                    SphereStyle::Uv => 0.0,
                    SphereStyle::Quads => 1.0,
                    SphereStyle::Triangles => 2.0,
                },
                f64::from(self.subdivisions),
                0.0,
            ],
        ]
    }

    /// The exact mesh (shared vertices, outward faces) for this request.
    pub fn mesh(&self) -> Result<MeshSphereData, String> {
        let (c, x, y, z, r) = (self.center, self.x, self.y, self.z, self.radius);
        match self.style {
            SphereStyle::Uv => mesh_sphere(c, x, y, z, r, self.vertical_count, self.around_count),
            SphereStyle::Quads => mesh_quad_sphere(c, x, y, z, r, self.subdivisions),
            SphereStyle::Triangles => mesh_icosphere(c, x, y, z, r, self.subdivisions),
        }
        .map_err(|e| e.reason())
    }
}

/// The options MeshSphere adds to Sphere's construction modes (reference help "Styles").
pub const STYLE_OPTIONS: [&str; 4] = ["Style", "VerticalFaces", "AroundFaces", "Subdivisions"];

/// OURS: the counts each option starts at before one is typed.
pub const DEFAULT_VERTICAL: f64 = 10.0;
pub const DEFAULT_AROUND: f64 = 10.0;
pub const DEFAULT_SUBDIVISIONS: f64 = 2.0;

/// Reference help: Style=UV (VerticalFaces, AroundFaces), Quads or Triangles (Subdivisions).
pub fn style_options() -> Vec<OptionSpec> {
    let number = |name: &str, v: f64| OptionSpec {
        name: name.into(),
        kind: OptionKind::NumberValue,
        default: Some(Value::Number(v)),
    };
    vec![
        OptionSpec {
            name: "Style".into(),
            kind: OptionKind::Enum(vec!["UV".into(), "Quads".into(), "Triangles".into()]),
            default: Some(Value::Text("UV".into())),
        },
        number("VerticalFaces", DEFAULT_VERTICAL),
        number("AroundFaces", DEFAULT_AROUND),
        number("Subdivisions", DEFAULT_SUBDIVISIONS),
    ]
}

fn count_option(protocol: &Protocol, name: &str) -> Result<u32, String> {
    let value = match protocol.option_value(name) {
        Some(Value::Number(v)) => *v,
        _ => return Err(format!("MeshSphere: {name} was not given")),
    };
    if !value.is_finite() || value.fract() != 0.0 {
        return Err(format!("MeshSphere: {name} must be a whole number"));
    }
    if value < 0.0 || value > f64::from(u32::MAX) {
        return Err(format!("MeshSphere: {name} is out of range"));
    }
    Ok(value as u32)
}

/// The validated `MeshSphere` request from the sphere Sphere's modes solved (centre,
/// frame, radius) and the Style options. What the generator refuses is refused by name.
pub fn from_primitive(
    sphere: &crate::primitives::PrimitiveRequest,
    protocol: &Protocol,
) -> Result<MeshSphereRequest, String> {
    let crate::primitives::Shape::Sphere { radius, .. } = sphere.shape else {
        return Err("MeshSphere: the construction did not give a sphere".into());
    };
    let style = match protocol.option_value("Style") {
        Some(Value::Text(t)) if t == "Quads" => SphereStyle::Quads,
        Some(Value::Text(t)) if t == "Triangles" => SphereStyle::Triangles,
        _ => SphereStyle::Uv,
    };
    let (vertical_count, around_count, subdivisions) = match style {
        SphereStyle::Uv => (
            count_option(protocol, "VerticalFaces")?,
            count_option(protocol, "AroundFaces")?,
            0,
        ),
        _ => (0, 0, count_option(protocol, "Subdivisions")?),
    };
    let request = MeshSphereRequest {
        center: sphere.center,
        x: sphere.x,
        y: sphere.y,
        z: sphere.z,
        radius,
        vertical_count,
        around_count,
        style,
        subdivisions,
    };
    request.mesh()?;
    Ok(request)
}
