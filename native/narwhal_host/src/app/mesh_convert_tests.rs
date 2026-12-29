// SPDX-License-Identifier: GPL-3.0-or-later
//! Mesh, ReduceMesh and MeshToNURB, typed as a user types them.
use super::*;
use crate::app::tests::{app, typed};
use std::collections::HashMap;

fn needs_opennurbs() {
    assert!(
        hd::opennurbs_available(),
        "this test needs the openNURBS document and must not skip"
    );
}

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

fn steps(a: &App) -> usize {
    doc(a).undo_count()
}

fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}

/// Adds a mesh with exactly these faces (quads stay quads), selected alone.
fn add(a: &mut App, vertices: &[P3], faces: &[[u32; 4]]) -> hd::Id {
    a.ensure_authority().unwrap();
    a.history.authority.as_mut().unwrap().pending_archive =
        Some(hd::build::mesh(vertices, faces).unwrap());
    let g = Geometry::Mesh {
        vertices: vertices.to_vec(),
        triangles: crate::app::meshcmds::drawn(faces),
    };
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    let k = a.scene.doc.objects.len() - 1;
    a.scene.selected = vec![k as u32];
    hd::Id(a.scene.doc.objects[k].id)
}

fn grid(n: u32) -> (Vec<P3>, Vec<[u32; 4]>) {
    let mut v = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            v.push([i as f64, j as f64, 0.0]);
        }
    }
    let at = |i: u32, j: u32| j * (n + 1) + i;
    let mut f = Vec::new();
    for j in 0..n {
        for i in 0..n {
            f.push([at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    (v, f)
}

fn mesh_at(a: &App, k: usize) -> (Vec<P3>, Vec<[u32; 3]>) {
    match &a.scene.doc.objects[k].geometry {
        Geometry::Mesh {
            vertices,
            triangles,
        } => (vertices.clone(), triangles.clone()),
        g => panic!("{g:?}"),
    }
}

/// (area, signed volume, every edge used once each way).
fn measured((v, t): &(Vec<P3>, Vec<[u32; 3]>)) -> (f64, f64, bool) {
    let (mut area, mut volume) = (0.0, 0.0);
    let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
    for f in t {
        let [a, b, c] = f.map(|i| v[i as usize]);
        let u: P3 = std::array::from_fn(|i| b[i] - a[i]);
        let w: P3 = std::array::from_fn(|i| c[i] - a[i]);
        let n = [
            u[1] * w[2] - u[2] * w[1],
            u[2] * w[0] - u[0] * w[2],
            u[0] * w[1] - u[1] * w[0],
        ];
        area += (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() / 2.0;
        volume += (a[0] * n[0] + a[1] * n[1] + a[2] * n[2]) / 6.0;
        for k in 0..3 {
            *edges.entry((f[k], f[(k + 1) % 3])).or_default() += 1;
        }
    }
    let closed = edges
        .iter()
        .all(|((a, b), n)| *n == 1 && edges.get(&(*b, *a)) == Some(&1));
    (area, volume, closed)
}

/// Mesh of an exact cylinder: a NEW closed mesh whose every vertex lies on the cylinder,
/// its volume close to pi r^2 h; the cylinder stays; ONE Undo step. More density gives
/// more polygons.
#[cfg(feature = "exact")]
#[test]
fn mesh_of_a_solid_is_closed_and_on_its_surface() {
    needs_opennurbs();
    let mut a = app();
    typed(&mut a, "Cylinder\n0,0,0\n2\n5\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
    a.scene.selected = vec![0];
    let before = steps(&a);
    typed(&mut a, "Mesh\n");
    assert_eq!(
        a.prompt(),
        "Polygon density, 0 for fewer to 1 for more <0.5> ( MaxDistance=Auto ):"
    );
    typed(&mut a, "\n");
    assert!(said(&a).contains("Mesh: added 1 mesh of "), "{}", said(&a));
    assert_eq!(steps(&a), before + 1, "one Undo step");
    assert_eq!(a.scene.doc.objects.len(), 2);
    assert!(matches!(
        a.scene.doc.objects[0].geometry,
        Geometry::Solid(_)
    ));
    let m = mesh_at(&a, 1);
    let (_, volume, closed) = measured(&m);
    assert!(closed, "a solid's mesh is closed");
    let exact = std::f64::consts::PI * 4.0 * 5.0;
    assert!(
        volume < exact && (exact - volume) / exact < 0.02,
        "{volume}"
    );
    for p in &m.0 {
        let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
        let on_side = (r - 2.0).abs() < 1e-6 && (-1e-9..=5.0 + 1e-9).contains(&p[2]);
        let on_cap = r <= 2.0 + 1e-9 && (p[2].abs() < 1e-9 || (p[2] - 5.0).abs() < 1e-9);
        assert!(on_side || on_cap, "{p:?} is off the cylinder");
    }
    let coarse = m.1.len();
    typed(&mut a, "Undo\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
    a.scene.selected = vec![0];
    typed(&mut a, "Mesh\n0.9\n");
    let fine = mesh_at(&a, 1).1.len();
    assert!(fine > coarse, "{fine} > {coarse}");
    typed(&mut a, "Undo\n");
    a.scene.selected = vec![0];
    // The kernel also bounds the angle between facets, so a typed distance shows when it
    // is tighter than the density's.
    typed(&mut a, "Mesh\nMaxDistance=0.0005\n\n");
    let tight = mesh_at(&a, 1).1.len();
    assert!(tight > fine, "{tight} > {fine}");
}

/// A planar surface meshes flat with its own area; a mesh is refused by name.
#[test]
fn mesh_of_a_surface_and_what_it_refuses() {
    needs_opennurbs();
    let mut a = app();
    typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
    a.scene.selected = vec![0];
    typed(&mut a, "Mesh\n\n");
    let m = mesh_at(&a, 1);
    let (area, _, closed) = measured(&m);
    assert!((area - 12.0).abs() < 1e-9 && !closed, "{area}");
    assert!(m.0.iter().all(|p| p[2] == 0.0));
    let (v, f) = grid(2);
    add(&mut a, &v, &f);
    let n = a.scene.doc.objects.len();
    typed(&mut a, "Mesh\n");
    assert!(
        said(&a).contains("is not a surface, polysurface or solid"),
        "{}",
        said(&a)
    );
    assert_eq!(a.scene.doc.objects.len(), n);
}

/// ReduceMesh halves a flat grid in ONE Undo step: same area, still flat, the outline
/// where it was; Undo gives the quads back. The prompt asks for the percent.
#[test]
fn reduce_mesh_halves_and_keeps_the_outline() {
    needs_opennurbs();
    let mut a = app();
    let (v, f) = grid(10);
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    typed(&mut a, "ReduceMesh\n");
    assert_eq!(
        a.prompt(),
        "Reduce the polygon count by percent <50> ( PlanarOnly=No ):"
    );
    typed(&mut a, "\n");
    let t = said(&a);
    let line = t.lines().last().unwrap();
    assert!(line.starts_with("ReduceMesh: reduced '"), "{t}");
    assert!(line.ends_with("from 200 to 100 polygons"), "{t}");
    assert_eq!(steps(&a), before + 1);
    let m = mesh_at(&a, 0);
    assert_eq!(m.1.len(), 100);
    let (area, _, _) = measured(&m);
    assert!((area - 100.0).abs() < 1e-9, "{area}");
    let (stored_v, stored_f) = doc(&a).mesh_faces(id).unwrap();
    assert_eq!(stored_f.len(), 100, "the document holds what is drawn");
    assert!(stored_v.iter().all(|p| p[2] == 0.0));
    for corner in [
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [0.0, 10.0, 0.0],
    ] {
        assert!(stored_v.contains(&corner));
    }
    assert_eq!(a.scene.selected, [0], "the selection stays");
    typed(&mut a, "Undo\n");
    assert_eq!(doc(&a).mesh_faces(id).unwrap().1, f);
    a.scene.selected = vec![0];
    typed(&mut a, "ReduceMesh\n100\n");
    assert!(said(&a).contains("type a percent above 0 and below 100"));
    // The 40 outline vertices stay, and a 40-sided region needs 38 triangles: the floor.
    typed(&mut a, "90\n");
    assert_eq!(mesh_at(&a, 0).1.len(), 38, "{}", said(&a));
}

/// MeshToNURB: the options show without a preselection; Yes for either is not
/// implemented yet. A closed cube of quads becomes ONE polysurface of 6 flat faces,
/// tagged mesh-derived, in ONE Undo step; the mesh stays. A mesh of two triangles gives
/// two faces.
#[test]
fn mesh_to_nurb_one_face_per_polygon() {
    needs_opennurbs();
    let mut a = app();
    let c = [
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 2., 0.],
        [0., 2., 0.],
        [0., 0., 2.],
        [2., 0., 2.],
        [2., 2., 2.],
        [0., 2., 2.],
    ];
    let f = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];
    add(&mut a, &c, &f);
    a.scene.selected.clear();
    typed(&mut a, "MeshToNURB\n");
    assert_eq!(
        a.prompt(),
        "Select meshes to convert to NURBS ( TrimTriangularFaces=No  UseNgons=No ):"
    );
    typed(&mut a, "UseNgons=Yes\n");
    assert!(said(&a).contains("MeshToNURB: UseNgons=Yes is not implemented yet"));
    typed(&mut a, "TrimTriangularFaces\n");
    assert!(said(&a).contains("TrimTriangularFaces=Yes is not implemented yet"));
    let before = steps(&a);
    let name = a.scene.doc.objects[0].id_string();
    typed(&mut a, &format!("{name}\n"));
    let t = said(&a);
    assert!(
        t.contains("MeshToNURB: added 1 mesh-derived polysurface of 6 faceted surfaces"),
        "{t}"
    );
    assert_eq!(steps(&a), before + 1);
    assert_eq!(a.scene.doc.objects.len(), 2);
    let Geometry::Brep { faces, .. } = &a.scene.doc.objects[1].geometry else {
        panic!("{:?}", a.scene.doc.objects[1].geometry)
    };
    assert_eq!(faces.len(), 6);
    let id = hd::Id(a.scene.doc.objects[1].id);
    let o = doc(&a).object(id).unwrap();
    assert_eq!(
        o.geometry.user_string(hd::REPRESENTATION_KEY),
        Some(hd::MESH_DERIVED),
        "faceted by definition, never analytic"
    );
    typed(&mut a, "Undo\n");
    assert_eq!(a.scene.doc.objects.len(), 1, "{}", said(&a));
    let tri = add(&mut a, &c[..4], &[[0, 1, 2, 2], [0, 2, 3, 3]]);
    let _ = tri;
    typed(&mut a, "MeshToNURB\n");
    assert!(said(&a).contains("of 2 faceted surfaces"), "{}", said(&a));
}

/// ExtractRenderMesh (#1596): a plane and a line preselected give one mesh of the plane's
/// area at Mesh's default density, with no prompt, in ONE Undo step; the line is skipped
/// and counted; the plane stays.
#[test]
fn extract_render_mesh_meshes_surfaces_and_skips_curves() {
    needs_opennurbs();
    let mut a = app();
    typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
    typed(&mut a, "Line\n0,5,0\n4,5,0\n");
    assert_eq!(a.scene.doc.objects.len(), 2);
    a.scene.selected = vec![0, 1];
    let before = steps(&a);
    typed(&mut a, "ExtractRenderMesh\n");
    let s = said(&a);
    assert!(
        s.contains("ExtractRenderMesh: skipped 1 object with no render mesh to extract"),
        "{s}"
    );
    assert!(s.contains("ExtractRenderMesh: added 1 mesh of "), "{s}");
    assert_eq!(steps(&a), before + 1, "one Undo step");
    assert_eq!(a.scene.doc.objects.len(), 3);
    assert!(matches!(
        a.scene.doc.objects[0].geometry,
        Geometry::Brep { .. }
    ));
    let m = mesh_at(&a, 2);
    let (area, _, closed) = measured(&m);
    assert!((area - 12.0).abs() < 1e-9 && !closed, "{area}");
    typed(&mut a, "Undo\n");
    assert_eq!(a.scene.doc.objects.len(), 2);
    // Only a curve: nothing is added and no Undo step is made.
    a.scene.selected = vec![1];
    let before = steps(&a);
    typed(&mut a, "ExtractRenderMesh\n");
    assert!(
        said(&a).ends_with("ExtractRenderMesh: nothing added"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before);
}
