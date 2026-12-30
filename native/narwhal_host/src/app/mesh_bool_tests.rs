// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshBooleanUnion/Difference/Intersection and WeldVertices, typed as a user types them.
use super::*;
use crate::app::tests::{app, typed};
use narwhal_pure_core::mesh_boolean::{closed_problem, volume};

type P3 = [f64; 3];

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

/// An axis box from `lo` to `hi`: 8 shared vertices, 6 outward quads.
fn cube(lo: P3, hi: P3) -> (Vec<P3>, Vec<[u32; 4]>) {
    let v = (0..8)
        .map(|i| {
            [
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            ]
        })
        .collect();
    let f = vec![
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    (v, f)
}

/// Adds a mesh with exactly these faces; nothing is left selected.
fn add(a: &mut App, (vertices, faces): &(Vec<P3>, Vec<[u32; 4]>)) -> hd::Id {
    a.ensure_authority().unwrap();
    a.history.authority.as_mut().unwrap().pending_archive =
        Some(hd::build::mesh(vertices, faces).unwrap());
    let g = Geometry::Mesh {
        vertices: vertices.clone(),
        triangles: crate::app::meshcmds::drawn(faces),
    };
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    a.scene.selected.clear();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

fn ids(a: &App) -> Vec<hd::Id> {
    doc(a).object_ids().to_vec()
}

/// (volume, closed, shells) of the stored mesh.
fn measured(a: &App, id: hd::Id) -> (f64, bool, u32) {
    let (v, f) = doc(a).mesh_faces(id).unwrap();
    let shells = narwhal_pure_core::mesh_pieces::pieces(&v, &f).1;
    (volume(&v, &f), closed_problem(&v, &f).is_none(), shells)
}

fn close(x: f64, want: f64) -> bool {
    (x - want).abs() <= 1e-9 * want.abs()
}

fn select(a: &mut App, which: &[hd::Id]) {
    a.scene.selected = a
        .scene
        .doc
        .objects
        .iter()
        .enumerate()
        .filter(|(_, o)| which.iter().any(|w| w.0 == o.id))
        .map(|(k, _)| k as u32)
        .collect();
}

/// Two overlapping boxes (preselected) -> one closed mesh of the exact union volume in
/// ONE Undo step; Undo brings both back.
#[test]
fn mesh_boolean_union_of_two_boxes_in_one_undo() {
    needs_opennurbs();
    let mut a = app();
    let b1 = add(&mut a, &cube([0.0; 3], [2.0; 3]));
    let b2 = add(&mut a, &cube([1.0, 0.5, 1.0], [3.0, 2.5, 2.5]));
    select(&mut a, &[b1, b2]);
    let before = steps(&a);
    typed(&mut a, "MeshBooleanUnion\n");
    assert!(
        said(&a).contains("MeshBooleanUnion: made 1 closed mesh"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before + 1, "one Undo step");
    let now = ids(&a);
    assert_eq!(now.len(), 1, "DeleteInput=Yes by default");
    let (vol, closed, shells) = measured(&a, now[0]);
    // 8 + 6 - overlap 1 x 1.5 x 1.
    assert!(close(vol, 8.0 + 6.0 - 1.5), "{vol}");
    assert!(closed && shells == 1);
    typed(&mut a, "Undo\n");
    assert_eq!(ids(&a), [b1, b2]);
    // DeleteInput=No keeps the inputs.
    select(&mut a, &[b1, b2]);
    typed(&mut a, "MeshBooleanUnion DeleteInput=No\n");
    assert_eq!(ids(&a).len(), 3);
}

/// Disjoint boxes: no change, no Undo step, a message. An open mesh and a surface are
/// refused by name.
#[test]
fn mesh_boolean_union_refuses_disjoint_open_and_nurbs() {
    needs_opennurbs();
    let mut a = app();
    let b1 = add(&mut a, &cube([0.0; 3], [1.0; 3]));
    let b2 = add(&mut a, &cube([5.0; 3], [6.0; 3]));
    select(&mut a, &[b1, b2]);
    let before = steps(&a);
    typed(&mut a, "MeshBooleanUnion\n");
    assert!(
        said(&a).ends_with("MeshBooleanUnion: the meshes do not overlap; nothing changed"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before);
    let mut open = cube([0.5; 3], [2.0; 3]);
    open.1.pop();
    let o = add(&mut a, &open);
    select(&mut a, &[b1, o]);
    typed(&mut a, "MeshBooleanUnion\n");
    let name = a.label_of(o);
    assert!(
        said(&a).ends_with(&format!(
            "'{name}' is not closed: it is open (an edge has only one face) or its normals \
             disagree; nothing changed"
        )),
        "{}",
        said(&a)
    );
    typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
    let plane = *ids(&a).last().unwrap();
    select(&mut a, &[b1, plane]);
    typed(&mut a, "MeshBooleanUnion\n");
    assert!(
        said(&a).contains("is not a mesh (mesh it first; BooleanUnion"),
        "{}",
        said(&a)
    );
    assert_eq!(
        steps(&a),
        before + 2,
        "only adding the open mesh and the Plane made steps"
    );
    typed(&mut a, "MeshBooleanUnion Bogus=1\n");
    assert!(said(&a).ends_with("unknown option 'Bogus=1'; nothing changed"));
}

/// Difference typed with nothing selected: subtract FROM, Enter, WITH, Enter. Exact
/// volume; a contained cutter makes a void (two shells). Each is ONE Undo step.
#[test]
fn mesh_boolean_difference_two_sets() {
    needs_opennurbs();
    let mut a = app();
    let big = add(&mut a, &cube([0.0; 3], [4.0; 3]));
    let cut = add(&mut a, &cube([3.0, 1.0, 1.0], [5.0, 2.0, 2.5]));
    let (bn, cn) = (
        a.scene.doc.objects[0].id_string(),
        a.scene.doc.objects[1].id_string(),
    );
    let before = steps(&a);
    typed(&mut a, "MeshBooleanDifference\n");
    assert_eq!(
        a.pick_for_prompt().as_deref(),
        Some("Select meshes to subtract from:")
    );
    typed(&mut a, &format!("{bn}\n\n"));
    assert_eq!(
        a.pick_for_prompt().as_deref(),
        Some("Select meshes to subtract with:")
    );
    typed(&mut a, &format!("{cn}\n\n"));
    assert_eq!(steps(&a), before + 1, "{}", said(&a));
    let now = ids(&a);
    assert_eq!(now.len(), 1);
    let (vol, closed, shells) = measured(&a, now[0]);
    assert!(close(vol, 64.0 - 1.5) && closed && shells == 1, "{vol}");
    typed(&mut a, "Undo\n");
    assert_eq!(ids(&a), [big, cut]);
    // A cutter inside: preselected target, then the cutter at the second prompt.
    let inner = add(&mut a, &cube([1.0; 3], [2.0; 3]));
    select(&mut a, &[big]);
    typed(&mut a, "MeshBooleanDifference\n");
    select(&mut a, &[inner]);
    typed(&mut a, "\n");
    let now = ids(&a);
    assert_eq!(now.len(), 2, "the other cutter stays: {}", said(&a));
    let (vol, closed, shells) = measured(&a, *now.last().unwrap());
    assert!(close(vol, 63.0) && closed && shells == 2, "{vol} {shells}");
}

/// Intersection: the overlap box, exact; disjoint sets change nothing and make no step.
#[test]
fn mesh_boolean_intersection_overlap_and_disjoint() {
    needs_opennurbs();
    let mut a = app();
    let b1 = add(&mut a, &cube([0.0; 3], [2.0; 3]));
    let b2 = add(&mut a, &cube([1.0, 0.5, -1.0], [3.0, 1.5, 1.25]));
    let far = add(&mut a, &cube([9.0; 3], [10.0; 3]));
    select(&mut a, &[b1]);
    let before = steps(&a);
    typed(&mut a, "MeshBooleanIntersection\n");
    select(&mut a, &[far]);
    typed(&mut a, "\n");
    assert!(said(&a).ends_with("the meshes do not overlap; nothing changed"));
    assert_eq!(steps(&a), before, "no Undo record");
    select(&mut a, &[b1]);
    typed(&mut a, "MeshBooleanIntersection\n");
    select(&mut a, &[b2]);
    typed(&mut a, "\n");
    assert_eq!(steps(&a), before + 1);
    let now = ids(&a);
    assert_eq!(now.len(), 2);
    let (vol, closed, _) = measured(&a, now[1]);
    assert!(close(vol, 1.25) && closed, "{vol}");
    typed(&mut a, "Undo\n");
    assert_eq!(ids(&a), [b1, b2, far]);
}

/// A box with 4 vertices of its own per face welds to 8 vertices, closed, ONE Undo step;
/// a tolerance below the gap welds nothing and makes no step.
#[test]
fn weld_vertices_welds_an_unwelded_box() {
    needs_opennurbs();
    let mut a = app();
    let (cv, cf) = cube([0.0; 3], [1.0; 3]);
    let mut v = Vec::new();
    let mut f = Vec::new();
    for q in &cf {
        let at = v.len() as u32;
        v.extend(q.iter().map(|&i| cv[i as usize]));
        f.push([at, at + 1, at + 2, at + 3]);
    }
    let id = add(&mut a, &(v, f));
    let near = add(&mut a, &{
        let mut c = cube([3.0; 3], [4.0; 3]);
        c.0[0][0] += 0.01;
        c
    });
    select(&mut a, &[near]);
    let before = steps(&a);
    typed(&mut a, "WeldVertices 0.001\n");
    assert!(said(&a).ends_with("nothing changed"), "{}", said(&a));
    assert_eq!(steps(&a), before);
    select(&mut a, &[id]);
    typed(&mut a, "WeldVertices\n");
    assert!(
        said(&a).ends_with("WeldVertices: merged 16 vertices"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before + 1);
    let (v, f) = doc(&a).mesh_faces(id).unwrap();
    assert_eq!(v.len(), 8);
    assert!(closed_problem(&v, &f).is_none());
    typed(&mut a, "Undo\n");
    assert_eq!(doc(&a).mesh_faces(id).unwrap().0.len(), 24);
}
