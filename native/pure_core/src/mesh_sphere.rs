//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact mesh-sphere generator (#1223): a closed latitude/longitude mesh whose
//! every vertex lies analytically on the sphere of the typed radius.
//!
//! `vertical_count` is the number of latitude bands from the top pole to the
//! bottom pole; `around_count` is the number of vertices on each interior
//! ring (the longitude divisions). With `V` vertical bands and `A` around:
//!
//! - vertices: `2 + (V - 1) * A` (both poles plus `V - 1` interior rings);
//! - faces: `V * A` (`A` top fan triangles, `A` bottom fan triangles and
//!   `(V - 2) * A` quads between interior rings);
//! - every undirected edge is shared by exactly two faces (closed mesh).
//!
//! Vertices are shared across faces, poles are single vertices, and faces are
//! wound so their normals point outward. The frame `(x, y, z)` must be
//! orthonormal and right-handed, as the active construction plane's is.

use crate::detmath::DetMath;
use std::f64::consts::PI;

/// The largest mesh this generator builds, in vertices. Counts whose product
/// would exceed it are refused rather than allocating without bound.
pub const MAX_VERTICES: usize = 1_048_576;

/// Why a mesh sphere was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshSphereError {
    NonFiniteInput,
    ZeroRadius,
    NegativeRadius,
    InvalidFrame,
    TooFewVerticalBands,
    TooFewAround,
    TooLarge,
}

impl MeshSphereError {
    /// The refusal message, naming `MeshSphere` as the command does.
    pub fn reason(self) -> String {
        let detail = match self {
            Self::NonFiniteInput => "the center, frame, radius and counts must be finite",
            Self::ZeroRadius => "radius must be positive (got 0)",
            Self::NegativeRadius => "radius must be positive",
            Self::InvalidFrame => "the frame must be orthonormal and right-handed",
            Self::TooFewVerticalBands => "vertical count must be at least 2",
            Self::TooFewAround => "around count must be at least 3",
            Self::TooLarge => "vertex count exceeds the mesh sphere limit",
        };
        format!("MeshSphere: {detail}")
    }
}

/// One mesh face: a fan triangle at a pole, or a quad between two rings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshSphereFace {
    Triangle([u32; 3]),
    Quad([u32; 4]),
}

impl MeshSphereFace {
    /// The vertex indices in winding order, owned.
    pub fn indices_vec(self) -> Vec<u32> {
        match self {
            Self::Triangle([a, b, c]) => vec![a, b, c],
            Self::Quad([a, b, c, d]) => vec![a, b, c, d],
        }
    }

    /// Call `f` on each vertex index in winding order.
    pub fn for_each_index(self, mut f: impl FnMut(u32)) {
        match self {
            Self::Triangle([a, b, c]) => {
                f(a);
                f(b);
                f(c);
            }
            Self::Quad([a, b, c, d]) => {
                f(a);
                f(b);
                f(c);
                f(d);
            }
        }
    }
}

/// A closed mesh sphere: shared vertices and outward-wound faces.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshSphere {
    pub vertices: Vec<[f64; 3]>,
    pub faces: Vec<MeshSphereFace>,
}

impl MeshSphere {
    /// The faces triangulated (each quad split on its `(0, 2)` diagonal,
    /// preserving winding), as the host's triangle mesh stores them.
    pub fn triangles(&self) -> Vec<[u32; 3]> {
        let mut out = Vec::with_capacity(self.faces.len());
        for face in &self.faces {
            match face {
                MeshSphereFace::Triangle(t) => out.push(*t),
                MeshSphereFace::Quad([a, b, c, d]) => {
                    out.push([*a, *b, *c]);
                    out.push([*a, *c, *d]);
                }
            }
        }
        out
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn orthonormal_right_handed(x: [f64; 3], y: [f64; 3], z: [f64; 3]) -> bool {
    // Genuine construction-plane axes are unit to rounding; anything grossly
    // off would put vertices off the typed sphere, so refuse it by name.
    let axes = [x, y, z];
    for a in axes {
        if (dot(a, a) - 1.0).abs() > 1e-9 {
            return false;
        }
    }
    dot(x, y).abs() <= 1e-9 && dot(y, z).abs() <= 1e-9 && dot(z, x).abs() <= 1e-9 && {
        let c = cross(x, y);
        (c[0] - z[0]).abs() <= 1e-9 && (c[1] - z[1]).abs() <= 1e-9 && (c[2] - z[2]).abs() <= 1e-9
    }
}

/// Build the mesh sphere at `center` with the typed `radius`, `vertical_count`
/// latitude bands and `around_count` longitude divisions, in the orthonormal
/// right-handed frame `(x, y, z)`.
pub fn mesh_sphere(
    center: [f64; 3],
    x: [f64; 3],
    y: [f64; 3],
    z: [f64; 3],
    radius: f64,
    vertical_count: u32,
    around_count: u32,
) -> Result<MeshSphere, MeshSphereError> {
    if !center
        .iter()
        .chain(x.iter())
        .chain(y.iter())
        .chain(z.iter())
        .all(|v| v.is_finite())
        || !radius.is_finite()
    {
        return Err(MeshSphereError::NonFiniteInput);
    }
    if radius == 0.0 {
        return Err(MeshSphereError::ZeroRadius);
    }
    if radius < 0.0 {
        return Err(MeshSphereError::NegativeRadius);
    }
    if !orthonormal_right_handed(x, y, z) {
        return Err(MeshSphereError::InvalidFrame);
    }
    if vertical_count < 2 {
        return Err(MeshSphereError::TooFewVerticalBands);
    }
    if around_count < 3 {
        return Err(MeshSphereError::TooFewAround);
    }
    let bands = vertical_count as usize;
    let around = around_count as usize;
    let Some(interior) = bands.checked_sub(1).and_then(|r| r.checked_mul(around)) else {
        return Err(MeshSphereError::TooLarge);
    };
    let Some(vertex_total) = interior.checked_add(2) else {
        return Err(MeshSphereError::TooLarge);
    };
    if vertex_total > MAX_VERTICES {
        return Err(MeshSphereError::TooLarge);
    }

    let place = |u: f64, v: f64, w: f64| -> [f64; 3] {
        [
            center[0] + x[0] * u + y[0] * v + z[0] * w,
            center[1] + x[1] * u + y[1] * v + z[1] * w,
            center[2] + x[2] * u + y[2] * v + z[2] * w,
        ]
    };

    let mut vertices: Vec<[f64; 3]> = Vec::with_capacity(vertex_total);
    // Top pole (index 0), placed exactly on the +z axis of the frame.
    vertices.push(place(0.0, 0.0, radius));
    for band in 1..bands {
        // Polar angle from +z; band 1 is the first ring below the top pole.
        let phi = PI * band as f64 / bands as f64;
        let (sin_phi, cos_phi) = phi.dsin_cos();
        let ring_r = radius * sin_phi;
        let w = radius * cos_phi;
        for j in 0..around {
            let theta = std::f64::consts::TAU * j as f64 / around as f64;
            let (sin_t, cos_t) = theta.dsin_cos();
            vertices.push(place(ring_r * cos_t, ring_r * sin_t, w));
        }
    }
    // Bottom pole (last index), placed exactly on the -z axis of the frame.
    vertices.push(place(0.0, 0.0, -radius));
    let bottom = (vertex_total - 1) as u32;

    let ring = |band: usize, j: usize| -> u32 { (1 + (band - 1) * around + j % around) as u32 };

    let mut faces: Vec<MeshSphereFace> = Vec::new();
    // Top fan: pole to the first ring.
    for j in 0..around {
        faces.push(MeshSphereFace::Triangle([0, ring(1, j), ring(1, j + 1)]));
    }
    // Quad bands between interior rings, wound (phi, theta) so the normal
    // points outward.
    for band in 1..bands - 1 {
        for j in 0..around {
            faces.push(MeshSphereFace::Quad([
                ring(band, j),
                ring(band + 1, j),
                ring(band + 1, j + 1),
                ring(band, j + 1),
            ]));
        }
    }
    // Bottom fan: the last ring to the bottom pole.
    for j in 0..around {
        faces.push(MeshSphereFace::Triangle([
            ring(bands - 1, j),
            bottom,
            ring(bands - 1, j + 1),
        ]));
    }

    Ok(MeshSphere { vertices, faces })
}
