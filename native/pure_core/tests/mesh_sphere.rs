//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Acceptance tests for the #1223 mesh-sphere generator:
//! 1. every vertex lies on the sphere of the typed radius within 1e-9;
//! 2. vertex and face counts follow the typed vertical/around counts;
//! 3. the mesh is closed (every edge shared by exactly two faces);
//! 4. radius 0 is refused.

use narwhal_pure_core::mesh_sphere::{mesh_sphere, MeshSphereError, MAX_VERTICES};
use std::collections::{BTreeMap, BTreeSet};

const X: [f64; 3] = [1.0, 0.0, 0.0];
const Y: [f64; 3] = [0.0, 1.0, 0.0];
const Z: [f64; 3] = [0.0, 0.0, 1.0];

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (dx, dy, dz) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// Newell's method: the face normal's direction is winding-independent of
/// which diagonal a quad is split on.
fn newell_normal(pts: &[[f64; 3]]) -> [f64; 3] {
    let mut n = [0.0; 3];
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    n
}

#[test]
fn vertices_lie_on_the_typed_sphere_and_counts_follow_the_typed_counts() {
    let center = [1.5, -2.0, 3.25];
    for (radius, vertical, around) in [
        (2.5_f64, 2_u32, 3_u32),
        (1.0, 4, 8),
        (7.25, 12, 20),
        (0.125, 3, 5),
    ] {
        let mesh = mesh_sphere(center, X, Y, Z, radius, vertical, around).unwrap();

        // Acceptance 1: every vertex on the sphere within 1e-9.
        for v in &mesh.vertices {
            assert!(
                (dist(*v, center) - radius).abs() <= 1e-9,
                "vertex {v:?} off sphere r={radius}"
            );
        }

        // Acceptance 2: counts follow the typed counts.
        let expect_vertices = 2 + (vertical as usize - 1) * around as usize;
        let expect_faces = vertical as usize * around as usize;
        let expect_triangles = 2 * around as usize * (vertical as usize - 1);
        assert_eq!(mesh.vertices.len(), expect_vertices, "vertices");
        assert_eq!(mesh.faces.len(), expect_faces, "faces");
        assert_eq!(mesh.triangles().len(), expect_triangles, "triangles");

        // Shared vertices: no duplicate positions (single poles).
        let unique: BTreeSet<String> = mesh
            .vertices
            .iter()
            .map(|v| format!("{:?}", v.map(|c| c.to_bits())))
            .collect();
        assert_eq!(unique.len(), mesh.vertices.len(), "duplicate vertex");

        // Acceptance 3: closed — each undirected edge in exactly two faces,
        // and every face normal points outward.
        let mut edges: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for face in &mesh.faces {
            let idx = face.indices_vec();
            let pts: Vec<[f64; 3]> = idx.iter().map(|&i| mesh.vertices[i as usize]).collect();
            let n = newell_normal(&pts);
            let centroid = [
                pts.iter().map(|p| p[0]).sum::<f64>() / pts.len() as f64 - center[0],
                pts.iter().map(|p| p[1]).sum::<f64>() / pts.len() as f64 - center[1],
                pts.iter().map(|p| p[2]).sum::<f64>() / pts.len() as f64 - center[2],
            ];
            let outward = n[0] * centroid[0] + n[1] * centroid[1] + n[2] * centroid[2];
            assert!(outward > 0.0, "face {idx:?} normal not outward");
            for w in idx.windows(2).chain(std::iter::once(&idx[idx.len() - 1..])) {
                let a = w[0];
                let b = if w.len() == 2 { w[1] } else { idx[0] };
                *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
            }
        }
        assert!(
            edges.values().all(|&c| c == 2),
            "mesh not closed: {:?}",
            edges.values().filter(|&&c| c != 2).collect::<Vec<_>>()
        );
    }
}

#[test]
fn a_rotated_frame_still_lies_on_the_sphere() {
    // 90 degrees about Z then 90 about X: x=(0,1,0), y=(0,0,1), z=(1,0,0) is
    // right-handed (x cross y = z).
    let x = [0.0, 1.0, 0.0];
    let y = [0.0, 0.0, 1.0];
    let z = [1.0, 0.0, 0.0];
    let center = [-1.0, 2.0, 0.5];
    let mesh = mesh_sphere(center, x, y, z, 3.0, 6, 10).unwrap();
    for v in &mesh.vertices {
        assert!((dist(*v, center) - 3.0).abs() <= 1e-9, "vertex {v:?}");
    }
    // Poles sit exactly on the frame's z axis through the centre.
    let top = [2.0, 2.0, 0.5];
    let bottom = [-4.0, 2.0, 0.5];
    let has_top = mesh.vertices.iter().any(|v| dist(*v, top) <= 1e-12);
    let has_bottom = mesh.vertices.iter().any(|v| dist(*v, bottom) <= 1e-12);
    assert!(has_top && has_bottom, "frame poles missing");
}

#[test]
fn radius_zero_and_invalid_counts_are_refused() {
    // Acceptance 4.
    assert!(matches!(
        mesh_sphere([0.0; 3], X, Y, Z, 0.0, 4, 8),
        Err(MeshSphereError::ZeroRadius)
    ));
    assert_eq!(
        mesh_sphere([0.0; 3], X, Y, Z, -1.0, 4, 8),
        Err(MeshSphereError::NegativeRadius)
    );
    assert_eq!(
        mesh_sphere([0.0; 3], X, Y, Z, 1.0, 1, 8),
        Err(MeshSphereError::TooFewVerticalBands)
    );
    assert_eq!(
        mesh_sphere([0.0; 3], X, Y, Z, 1.0, 4, 2),
        Err(MeshSphereError::TooFewAround)
    );
    assert_eq!(
        mesh_sphere([0.0; 3], X, Y, Z, 1.0, 4, 8),
        mesh_sphere([0.0; 3], X, Y, Z, 1.0, 4, 8)
    );
    // A count product past the vertex limit is refused, not allocated.
    let huge = (MAX_VERTICES as u32 / 2 + 1, 4_u32);
    assert!(matches!(
        mesh_sphere([0.0; 3], X, Y, Z, 1.0, huge.0, huge.1),
        Err(MeshSphereError::TooLarge)
    ));
    // A scaled (non-unit) frame would leave the typed sphere: refused.
    assert_eq!(
        mesh_sphere([0.0; 3], [2.0, 0.0, 0.0], Y, Z, 1.0, 4, 8),
        Err(MeshSphereError::InvalidFrame)
    );
}
