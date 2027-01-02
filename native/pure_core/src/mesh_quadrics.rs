//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact mesh ellipsoid (#1486) and mesh truncated cone (#1487) generators. These are
//! mesh commands: the output is a polygon mesh by request, and every vertex lies
//! analytically on the typed quadric.
//!
//! * `mesh_ellipsoid`: the `mesh_sphere` lattice of the unit sphere mapped by the three
//!   semi-axes. Its poles lie on the FIRST axis (the vertical count runs along it); fan
//!   triangles at the poles, quads between, shared vertices, outward faces, closed.
//! * `mesh_truncated_cone`: `vertical + 1` rings from the base circle to the top circle,
//!   their radii interpolated linearly, joined by quads; `solid` closes each end by a
//!   triangle fan about its centre (shared vertices, outward faces, closed), otherwise the
//!   two rims stay open and there are no centre vertices.

use crate::detmath::DetMath;
use crate::mesh_sphere::{mesh_sphere, MeshSphere, MeshSphereFace, MAX_VERTICES};

/// A closed mesh: shared vertices and outward-wound triangles and quads.
pub type QuadricMesh = MeshSphere;

/// Why a mesh ellipsoid or truncated cone was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuadricError {
    NonFiniteInput,
    /// The named axis or radius is zero (0, 1, 2: first, second, third axis or the
    /// base radius, top radius, height).
    Zero(usize),
    /// The second axis runs along the first.
    Parallel,
    TooFewVertical,
    TooFewAround,
    TooLarge,
}

impl QuadricError {
    /// The refusal message, naming the command.
    pub fn reason(self, command: &str) -> String {
        let ellipsoid = command == "MeshEllipsoid";
        let detail = match self {
            Self::NonFiniteInput => "the points, lengths and counts must be finite".to_string(),
            Self::Zero(k) if ellipsoid => {
                format!(
                    "the {} axis must not be zero",
                    ["first", "second", "third"][k]
                )
            }
            Self::Zero(1) => "the top radius must not be zero (that is MeshCone)".into(),
            Self::Zero(k) => format!("the {} must not be zero", ["base radius", "", "height"][k]),
            Self::Parallel => "the second axis must not run along the first".into(),
            Self::TooFewVertical if ellipsoid => "vertical count must be at least 2".into(),
            Self::TooFewVertical => "vertical count must be at least 1".into(),
            Self::TooFewAround => "around count must be at least 3".into(),
            Self::TooLarge => "the counts give too many vertices".into(),
        };
        format!("{command}: {detail}")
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
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn finite(p: &[[f64; 3]]) -> bool {
    p.iter().flatten().all(|v| v.is_finite())
}

/// The ellipsoid at `center` with the first semi-axis from the centre to `first`, the
/// second towards `second` (its part perpendicular to the first) and the third, of
/// length `third`, perpendicular to both (right-handed). `vertical` bands run from pole
/// to pole along the first axis, `around` vertices on each ring.
pub fn mesh_ellipsoid(
    center: [f64; 3],
    first: [f64; 3],
    second: [f64; 3],
    third: f64,
    vertical: u32,
    around: u32,
) -> Result<QuadricMesh, QuadricError> {
    if !finite(&[center, first, second]) || !third.is_finite() {
        return Err(QuadricError::NonFiniteInput);
    }
    let a1 = sub(first, center);
    let r1 = dot(a1, a1).sqrt();
    if r1 <= 1e-12 * (1.0 + center.iter().fold(0.0f64, |m, v| m.max(v.abs()))) {
        return Err(QuadricError::Zero(0));
    }
    let u1 = scale(a1, 1.0 / r1);
    let s = sub(second, center);
    if dot(s, s).sqrt() <= 1e-12 * r1 {
        return Err(QuadricError::Zero(1));
    }
    let a2 = sub(s, scale(u1, dot(s, u1)));
    let r2 = dot(a2, a2).sqrt();
    if r2 <= 1e-12 * r1.max(dot(s, s).sqrt()) {
        return Err(QuadricError::Parallel);
    }
    let r3 = third.abs();
    if r3 <= 1e-12 * r1 {
        return Err(QuadricError::Zero(2));
    }
    let u2 = scale(a2, 1.0 / r2);
    let u3 = cross(u1, u2);
    let unit = mesh_sphere(
        [0.0; 3],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        1.0,
        vertical,
        around,
    )
    .map_err(|e| {
        use crate::mesh_sphere::MeshSphereError as E;
        match e {
            E::TooFewVerticalBands => QuadricError::TooFewVertical,
            E::TooFewAround => QuadricError::TooFewAround,
            E::TooLarge => QuadricError::TooLarge,
            _ => QuadricError::NonFiniteInput,
        }
    })?;
    // The sphere's (x, y, z) become (second, third, first): right-handed, as
    // u2 x u3 = u1, so the outward winding stays outward.
    let vertices = unit
        .vertices
        .iter()
        .map(|&[x, y, z]| {
            std::array::from_fn(|k| {
                center[k] + u2[k] * (r2 * x) + u3[k] * (r3 * y) + u1[k] * (r1 * z)
            })
        })
        .collect();
    Ok(MeshSphere {
        vertices,
        faces: unit.faces,
    })
}

/// The truncated cone with its base circle about `base` (radius `base_radius`) in the
/// plane perpendicular to the axis `base` -> `top`, its top circle about `top` (radius
/// `top_radius`). `x_hint` gives the direction of the first vertex of every ring (its
/// part perpendicular to the axis; any other direction when it runs along the axis).
/// `solid` caps both ends; without it the rims stay open.
#[allow(clippy::too_many_arguments)]
pub fn mesh_truncated_cone(
    base: [f64; 3],
    top: [f64; 3],
    x_hint: [f64; 3],
    base_radius: f64,
    top_radius: f64,
    vertical: u32,
    around: u32,
    solid: bool,
) -> Result<QuadricMesh, QuadricError> {
    if !finite(&[base, top, x_hint]) || !base_radius.is_finite() || !top_radius.is_finite() {
        return Err(QuadricError::NonFiniteInput);
    }
    let axis = sub(top, base);
    let h = dot(axis, axis).sqrt();
    let size = 1.0 + base.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if h <= 1e-12 * size {
        return Err(QuadricError::Zero(2));
    }
    let (r0, r1) = (base_radius.abs(), top_radius.abs());
    if r0 <= 1e-12 * h {
        return Err(QuadricError::Zero(0));
    }
    if r1 <= 1e-12 * h {
        return Err(QuadricError::Zero(1));
    }
    if vertical < 1 {
        return Err(QuadricError::TooFewVertical);
    }
    if around < 3 {
        return Err(QuadricError::TooFewAround);
    }
    let (v, a) = (vertical as usize, around as usize);
    let total = (v + 1)
        .checked_mul(a)
        .and_then(|n| n.checked_add(2))
        .filter(|n| *n <= MAX_VERTICES)
        .ok_or(QuadricError::TooLarge)?;
    let z = scale(axis, 1.0 / h);
    let mut x = sub(x_hint, scale(z, dot(x_hint, z)));
    if dot(x, x).sqrt() <= 1e-9 * dot(x_hint, x_hint).sqrt().max(1e-300) {
        let other = if z[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        x = sub(other, scale(z, dot(other, z)));
    }
    let x = scale(x, 1.0 / dot(x, x).sqrt());
    let y = cross(z, x);
    let mut vertices = Vec::with_capacity(total);
    for k in 0..=v {
        let f = k as f64 / v as f64;
        let r = r0 + (r1 - r0) * f;
        let c: [f64; 3] = std::array::from_fn(|i| base[i] + axis[i] * f);
        for j in 0..a {
            let (s, co) = (std::f64::consts::TAU * j as f64 / a as f64).dsin_cos();
            vertices.push(std::array::from_fn(|i| {
                c[i] + x[i] * (r * co) + y[i] * (r * s)
            }));
        }
    }
    let (cb, ct) = ((v + 1) * a, (v + 1) * a + 1);
    if solid {
        vertices.push(base);
        vertices.push(top);
    }
    let ring = |k: usize, j: usize| (k * a + j % a) as u32;
    let mut faces = Vec::with_capacity(v * a + 2 * a);
    for j in (0..a).filter(|_| solid) {
        faces.push(MeshSphereFace::Triangle([
            cb as u32,
            ring(0, j + 1),
            ring(0, j),
        ]));
    }
    for k in 0..v {
        for j in 0..a {
            faces.push(MeshSphereFace::Quad([
                ring(k, j),
                ring(k, j + 1),
                ring(k + 1, j + 1),
                ring(k + 1, j),
            ]));
        }
    }
    for j in (0..a).filter(|_| solid) {
        faces.push(MeshSphereFace::Triangle([
            ct as u32,
            ring(v, j),
            ring(v, j + 1),
        ]));
    }
    Ok(MeshSphere { vertices, faces })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Every undirected edge in exactly two faces, used once in each direction.
    fn closed(m: &QuadricMesh) -> bool {
        let mut directed: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for f in &m.faces {
            let v = f.indices_vec();
            for i in 0..v.len() {
                *directed.entry((v[i], v[(i + 1) % v.len()])).or_default() += 1;
            }
        }
        directed
            .iter()
            .all(|(&(a, b), &n)| n == 1 && directed.get(&(b, a)) == Some(&1))
    }

    fn euler(m: &QuadricMesh) -> i64 {
        let mut edges = std::collections::BTreeSet::new();
        for f in &m.faces {
            let v = f.indices_vec();
            for i in 0..v.len() {
                let (a, b) = (v[i], v[(i + 1) % v.len()]);
                edges.insert((a.min(b), a.max(b)));
            }
        }
        m.vertices.len() as i64 - edges.len() as i64 + m.faces.len() as i64
    }

    /// The signed volume (divergence theorem): positive when the faces wind outward.
    fn volume(m: &QuadricMesh) -> f64 {
        let mut vol = 0.0;
        for f in &m.faces {
            let v = f.indices_vec();
            for i in 1..v.len() - 1 {
                let [a, b, c] = [v[0], v[i], v[i + 1]].map(|k| m.vertices[k as usize]);
                vol += dot(a, cross(b, c)) / 6.0;
            }
        }
        vol
    }

    #[test]
    fn ellipsoid_vertices_lie_on_it_and_it_is_closed() {
        let c = [1.0, 2.0, 3.0];
        let m = mesh_ellipsoid(c, [4.0, 2.0, 3.0], [1.0, 4.0, 3.0], 1.0, 4, 8).unwrap();
        for p in &m.vertices {
            let d = sub(*p, c);
            let e = (d[0] / 3.0).dpowi(2) + (d[1] / 2.0).dpowi(2) + d[2].dpowi(2);
            assert!((e - 1.0).abs() < 1e-12, "{p:?} {e}");
        }
        assert_eq!(m.vertices.len(), 2 + 3 * 8);
        assert_eq!(m.faces.len(), 4 * 8);
        assert!(closed(&m));
        assert_eq!(euler(&m), 2);
        assert!(volume(&m) > 0.0, "outward faces");
        // The poles are on the first axis.
        assert_eq!(m.vertices[0], [4.0, 2.0, 3.0]);
        assert_eq!(*m.vertices.last().unwrap(), [-2.0, 2.0, 3.0]);
    }

    #[test]
    fn ellipsoid_second_axis_is_made_perpendicular() {
        let m = mesh_ellipsoid([0.0; 3], [3.0, 0.0, 0.0], [5.0, 2.0, 0.0], 1.0, 2, 4).unwrap();
        // The ring's first vertex is on the second axis, at length 2 (not along 5,2).
        let p = m.vertices[1];
        assert!((p[0]).abs() < 1e-12 && (p[1] - 2.0).abs() < 1e-12, "{p:?}");
    }

    #[test]
    fn ellipsoid_refusals() {
        let e = |f, s, t| mesh_ellipsoid([0.0; 3], f, s, t, 4, 8).unwrap_err();
        assert_eq!(e([0.0; 3], [0., 1., 0.], 1.0), QuadricError::Zero(0));
        assert_eq!(e([2., 0., 0.], [0.0; 3], 1.0), QuadricError::Zero(1));
        assert_eq!(e([2., 0., 0.], [4., 0., 0.], 1.0), QuadricError::Parallel);
        assert_eq!(e([2., 0., 0.], [0., 1., 0.], 0.0), QuadricError::Zero(2));
        assert_eq!(
            QuadricError::Zero(1).reason("MeshEllipsoid"),
            "MeshEllipsoid: the second axis must not be zero"
        );
    }

    #[test]
    fn truncated_cone_rings_taper_linearly_and_it_is_closed() {
        let m = mesh_truncated_cone(
            [0.0; 3],
            [0.0, 0.0, 4.0],
            [1.0, 0.0, 0.0],
            3.0,
            1.0,
            2,
            6,
            true,
        )
        .unwrap();
        for (k, (r, z)) in [(3.0, 0.0), (2.0, 2.0), (1.0, 4.0)].into_iter().enumerate() {
            for j in 0..6 {
                let p = m.vertices[k * 6 + j];
                assert!((p[0].dhypot(p[1]) - r).abs() < 1e-12, "{k} {p:?}");
                assert!((p[2] - z).abs() < 1e-12, "{k} {p:?}");
            }
        }
        assert_eq!(m.vertices[0], [3.0, 0.0, 0.0], "the first vertex is on x");
        assert_eq!(m.vertices.len(), 3 * 6 + 2);
        assert_eq!(m.faces.len(), 2 * 6 + 2 * 6);
        assert!(closed(&m));
        assert_eq!(euler(&m), 2);
        assert!(volume(&m) > 0.0, "outward faces");
        // Solid=No: the same rings, no centres and no caps; both rims are open.
        let open = mesh_truncated_cone(
            [0.0; 3],
            [0.0, 0.0, 4.0],
            [1.0, 0.0, 0.0],
            3.0,
            1.0,
            2,
            6,
            false,
        )
        .unwrap();
        assert_eq!(open.vertices[..], m.vertices[..3 * 6]);
        assert_eq!(open.faces.len(), 2 * 6);
        assert!(!closed(&open));
    }

    #[test]
    fn truncated_cone_refusals() {
        let t = |top, r0, r1| {
            mesh_truncated_cone([0.0; 3], top, [1.0, 0.0, 0.0], r0, r1, 1, 6, true).unwrap_err()
        };
        assert_eq!(t([0.0; 3], 3.0, 1.0), QuadricError::Zero(2));
        assert_eq!(t([0., 0., 4.], 0.0, 1.0), QuadricError::Zero(0));
        assert_eq!(t([0., 0., 4.], 3.0, 0.0), QuadricError::Zero(1));
        assert_eq!(
            QuadricError::Zero(2).reason("MeshTruncatedCone"),
            "MeshTruncatedCone: the height must not be zero"
        );
    }
}
