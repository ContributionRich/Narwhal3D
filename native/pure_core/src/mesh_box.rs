//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshBox` (#1222): a closed quad mesh of a box with a typed number of faces
//! along each axis. Vertices are shared across the six sides and every quad is
//! wound so its normal points outward.

use std::collections::HashMap;

/// The largest mesh this generator builds, in vertices.
pub const MAX_VERTICES: u64 = 1_048_576;

/// Why a mesh box was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshBoxError {
    NonFiniteInput,
    InvalidFrame,
    EmptySize,
    ZeroCount,
    TooLarge,
}

impl MeshBoxError {
    /// The refusal message, naming `MeshBox` as the command does.
    pub fn reason(self) -> String {
        let detail = match self {
            Self::NonFiniteInput => "the box is not finite",
            Self::InvalidFrame => "the construction plane is not a right-handed unit frame",
            Self::EmptySize => "the box must have a positive size in every direction",
            Self::ZeroCount => "face counts must be at least 1",
            Self::TooLarge => "the face counts make too large a mesh",
        };
        format!("MeshBox: {detail}")
    }
}

/// Shared vertices and outward quads.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshBox {
    pub vertices: Vec<[f64; 3]>,
    pub faces: Vec<[u32; 4]>,
}

impl MeshBox {
    /// Each quad split along its first diagonal, for triangle displays.
    pub fn triangles(&self) -> Vec<[u32; 3]> {
        self.faces
            .iter()
            .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
            .collect()
    }
}

fn right_handed_unit(x: [f64; 3], y: [f64; 3], z: [f64; 3]) -> bool {
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cross = [
        x[1] * y[2] - x[2] * y[1],
        x[2] * y[0] - x[0] * y[2],
        x[0] * y[1] - x[1] * y[0],
    ];
    [x, y, z].iter().all(|&a| (dot(a, a) - 1.0).abs() <= 1e-9)
        && dot(x, y).abs() <= 1e-9
        && (0..3).all(|i| (cross[i] - z[i]).abs() <= 1e-9)
}

/// Build the box that starts at `corner` and extends `size` along the frame
/// `(x, y, z)`, with `counts` faces along those axes.
pub fn mesh_box(
    corner: [f64; 3],
    x: [f64; 3],
    y: [f64; 3],
    z: [f64; 3],
    size: [f64; 3],
    counts: [u32; 3],
) -> Result<MeshBox, MeshBoxError> {
    if !corner
        .iter()
        .chain(&x)
        .chain(&y)
        .chain(&z)
        .chain(&size)
        .all(|v| v.is_finite())
    {
        return Err(MeshBoxError::NonFiniteInput);
    }
    if !right_handed_unit(x, y, z) {
        return Err(MeshBoxError::InvalidFrame);
    }
    if size.iter().any(|&s| s <= 0.0) {
        return Err(MeshBoxError::EmptySize);
    }
    if counts.contains(&0) {
        return Err(MeshBoxError::ZeroCount);
    }
    // A closed lattice surface has two more vertices than quads.
    let [a, b, c] = counts.map(u64::from);
    let quads = [(a, b), (b, c), (a, c)]
        .iter()
        .try_fold(0u64, |sum, &(m, n)| {
            sum.checked_add(m.checked_mul(n)?.checked_mul(2)?)
        })
        .ok_or(MeshBoxError::TooLarge)?;
    if quads > MAX_VERTICES - 2 {
        return Err(MeshBoxError::TooLarge);
    }

    let mut vertices = Vec::with_capacity(quads as usize + 2);
    let mut faces = Vec::with_capacity(quads as usize);
    let mut seen: HashMap<[u32; 3], u32> = HashMap::new();
    let mut vertex = |at: [u32; 3]| -> u32 {
        *seen.entry(at).or_insert_with(|| {
            // The far side is exactly `size`, not a rounded multiple of a step.
            let [u, v, w] = std::array::from_fn(|i| {
                if at[i] == counts[i] {
                    size[i]
                } else {
                    size[i] * f64::from(at[i]) / f64::from(counts[i])
                }
            });
            vertices.push(std::array::from_fn(|i| {
                corner[i] + x[i] * u + y[i] * v + z[i] * w
            }));
            (vertices.len() - 1) as u32
        })
    };
    for axis in 0..3 {
        // `u` cross `v` points along +axis.
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        for far in [false, true] {
            for i in 0..counts[u] {
                for j in 0..counts[v] {
                    let mut quad = [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(du, dv)| {
                        let mut at = [0; 3];
                        at[axis] = if far { counts[axis] } else { 0 };
                        at[u] = i + du;
                        at[v] = j + dv;
                        vertex(at)
                    });
                    if !far {
                        quad.reverse();
                    }
                    faces.push(quad);
                }
            }
        }
    }
    Ok(MeshBox { vertices, faces })
}
