// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshBooleanUnion/Difference/Intersection and WeldVertices, typed as a user types them.
use super::*;
use crate::app::tests::{app, typed};
use narwhal_pure_core::mesh_boolean::{closed_problem, volume};

type P3 = [f64; 3];
type MeshPair = (Vec<P3>, Vec<[u32; 4]>);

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

/// The unit box with 4 vertices of its own per face (24 vertices, 3 at each corner).
fn unwelded_box(a: &mut App) -> hd::Id {
    let (cv, cf) = cube([0.0; 3], [1.0; 3]);
    let mut v = Vec::new();
    let mut f = Vec::new();
    for q in &cf {
        let at = v.len() as u32;
        v.extend(q.iter().map(|&i| cv[i as usize]));
        f.push([at, at + 1, at + 2, at + 3]);
    }
    add(a, &(v, f))
}

fn framed(a: &mut App) -> impl Fn(P3) -> (f64, f64) {
    a.scene
        .camera_mut()
        .zoom_extents([-1.0, -1.0, -1.0], [2.0, 2.0, 2.0]);
    a.sync();
    let cam = *a.scene.camera();
    move |p| crate::snap::project(&cam, p).unwrap()
}

/// #1652: Ctrl+Shift click picks a mesh vertex as a sub-object (drawn highlighted, the
/// mesh not selected). Two quads 0.3 apart side by side have two near pairs; with one
/// vertex of each of the first pair picked, only that pair welds at 0.5: 7 vertices,
/// ONE Undo step, and Undo restores all 8.
#[test]
fn weld_vertices_welds_only_the_picked_vertices() {
    needs_opennurbs();
    let mut a = app();
    let v = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.3, 0.0, 0.0],
        [2.3, 0.0, 0.0],
        [2.3, 1.0, 0.0],
        [1.3, 1.0, 0.0],
    ];
    let id = add(&mut a, &(v, vec![[0, 1, 2, 3], [4, 5, 6, 7]]));
    a.scene
        .camera_mut()
        .zoom_extents([0.5, -0.5, -0.5], [1.8, 1.5, 0.5]);
    a.sync();
    let cam = *a.scene.camera();
    let at = |p: P3| crate::snap::project(&cam, p).unwrap();
    // The far one first: the Gumball drawn at a picked vertex points +x, over the other.
    for p in [[1.3, 0.0, 0.0], [1.0, 0.0, 0.0]] {
        let (x, y) = at(p);
        a.click_with(x, y, true, true);
    }
    assert!(a.scene.selected.is_empty(), "the mesh is not selected");
    let mut picked: Vec<u32> = a.sel_parts.iter().map(|p| p.2).collect();
    picked.sort_unstable();
    assert_eq!(picked, [1, 4], "{:?}", a.sel_parts);
    assert!(a
        .sel_parts
        .iter()
        .all(|p| p.1 == narwhal_host_select::PartKind::Vertex));
    assert!(
        !a.hud.marks.part_points.is_empty(),
        "the vertices are drawn picked"
    );
    let before = steps(&a);
    typed(&mut a, "WeldVertices 0.5\n");
    assert!(
        said(&a).ends_with("WeldVertices: merged 1 vertices"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before + 1, "one Undo step");
    let (v, _) = doc(&a).mesh_faces(id).unwrap();
    assert_eq!(v.len(), 7, "only the picked pair welds: {v:?}");
    let has = |q: P3| v.iter().any(|p| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-6));
    assert!(
        has([1.0, 1.0, 0.0]) && has([1.3, 1.0, 0.0]),
        "the other pair stays"
    );
    assert!(
        has([1.15, 0.0, 0.0]),
        "the picked pair meets at its average: {v:?}"
    );
    assert!(a.sel_parts.is_empty(), "the spent picks are cleared");
    typed(&mut a, "Undo\n");
    assert_eq!(doc(&a).mesh_faces(id).unwrap().0.len(), 8);
    assert_eq!(steps(&a), before);
}

/// #1652: a Ctrl+Shift window around one corner picks its 3 vertices (and nothing of the
/// rest); they weld into one: 22 vertices. A tolerance below the picks' gap makes no
/// step, and a picked vertex of a non-mesh is refused by name.
#[test]
fn weld_vertices_welds_a_ctrl_shift_window_of_vertices() {
    needs_opennurbs();
    let mut a = app();
    let id = unwelded_box(&mut a);
    let at = framed(&mut a);
    let (x, y) = at([0.0, 0.0, 0.0]);
    a.press_with(x - 12.0, y - 12.0, true, true);
    a.release(x + 12.0, y + 12.0);
    assert_eq!(a.sel_parts.len(), 3, "{:?}", a.sel_parts);
    assert!(a.scene.selected.is_empty());
    assert!(!a.hud.marks.part_points.is_empty());
    let (v, _) = doc(&a).mesh_faces(id).unwrap();
    for p in &a.sel_parts {
        assert_eq!(v[p.2 as usize], [0.0; 3], "the stored vertex numbering");
    }
    let before = steps(&a);
    typed(&mut a, "WeldVertices\n");
    assert!(
        said(&a).ends_with("WeldVertices: merged 2 vertices"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before + 1);
    assert_eq!(doc(&a).mesh_faces(id).unwrap().0.len(), 22);
    typed(&mut a, "Undo\n");
    assert_eq!(doc(&a).mesh_faces(id).unwrap().0.len(), 24);
    // Picks of different corners are farther apart than the tolerance: nothing welds.
    a.sel_parts = vec![
        (
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Vertex,
            0,
        ),
        (
            u128::from_le_bytes(id.0),
            narwhal_host_select::PartKind::Vertex,
            1,
        ),
    ];
    let before = steps(&a);
    typed(&mut a, "WeldVertices 0.5\n");
    assert!(said(&a).ends_with("nothing changed"), "{}", said(&a));
    assert_eq!(steps(&a), before, "no Undo record");
}

/// Parity B36: DeleteInput is remembered for the next run, and it can be typed at the
/// selection prompt (it was read as an object name: "No object named 'DeleteInput=No'").
#[test]
fn delete_input_is_sticky_and_typed_at_the_selection_prompt() {
    needs_opennurbs();
    let mut a = app();
    let b1 = add(&mut a, &cube([0.0; 3], [2.0; 3]));
    let b2 = add(&mut a, &cube([1.0, 0.5, 1.0], [3.0, 2.5, 2.5]));
    // Nothing selected: the prompt asks; the option is typed there.
    typed(&mut a, "MeshBooleanUnion\nDeleteInput=No\n");
    assert!(!said(&a).contains("No object named"), "{}", said(&a));
    select(&mut a, &[b1, b2]);
    typed(&mut a, "\n");
    assert_eq!(
        ids(&a).len(),
        3,
        "DeleteInput=No typed at the prompt keeps the inputs"
    );
    typed(&mut a, "Undo\n");
    // Next run with no option: No is remembered.
    select(&mut a, &[b1, b2]);
    typed(&mut a, "MeshBooleanUnion\n");
    assert_eq!(ids(&a).len(), 3, "DeleteInput=No remembered");
    typed(&mut a, "Undo\n");
    select(&mut a, &[b1, b2]);
    typed(&mut a, "MeshBooleanUnion DeleteInput=Yes\n");
    assert_eq!(ids(&a).len(), 1);
}

/// Two quads whose shared edge lies 1e-5 apart, as two meshes (#1746).
fn quads_apart() -> (MeshPair, MeshPair) {
    (
        (
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            vec![[0, 1, 2, 3]],
        ),
        (
            vec![
                [1.0, 1.00001, 0.0],
                [0.0, 1.00001, 0.0],
                [0.0, 2.00001, 0.0],
                [1.0, 2.00001, 0.0],
            ],
            vec![[0, 1, 2, 3]],
        ),
    )
}

/// #1746: the two quads stitch into a single welded mesh (the seam pairs meet at their
/// averages), ONE Undo step brings both meshes back.
#[test]
fn stitch_two_quads_apart_into_one_mesh_in_one_undo() {
    needs_opennurbs();
    let mut a = app();
    let (qa, qb) = quads_apart();
    let a1 = add(&mut a, &qa);
    let b1 = add(&mut a, &qb);
    select(&mut a, &[a1, b1]);
    let before = steps(&a);
    typed(&mut a, "Stitch Tolerance=0.001\n");
    assert!(
        said(&a).ends_with(
            "Stitch: stitched 2 vertices; 6 naked edges remain; joined 2 meshes into one"
        ),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before + 1, "one Undo step");
    let now = ids(&a);
    assert_eq!(now.len(), 1, "the two meshes are one");
    let (v, f) = doc(&a).mesh_faces(now[0]).unwrap();
    assert_eq!((v.len(), f.len()), (6, 2));
    assert_eq!(narwhal_pure_core::mesh_edit::naked_edges(&f).len(), 6);
    assert!(
        v.iter()
            .any(|p| p[0] == 1.0 && (p[1] - 1.000005).abs() < 1e-9),
        "the seam meets at the average: {v:?}"
    );
    typed(&mut a, "Undo\n");
    assert_eq!(ids(&a), [a1, b1]);
    assert_eq!(doc(&a).mesh_faces(a1).unwrap(), qa);
    assert_eq!(doc(&a).mesh_faces(b1).unwrap(), qb);
}

/// #1746: a seam inside one mesh welds the same way, in place.
#[test]
fn stitch_seam_within_one_mesh() {
    needs_opennurbs();
    let mut a = app();
    let seam: (Vec<P3>, Vec<[u32; 4]>) = (
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0001, 0.0],
        ],
        vec![[0, 1, 2, 2], [0, 4, 3, 3]],
    );
    let id = add(&mut a, &seam);
    select(&mut a, &[id]);
    let before = steps(&a);
    typed(&mut a, "Stitch 0.001\n");
    assert!(
        said(&a).ends_with("Stitch: stitched 1 vertex; 4 naked edges remain"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before + 1);
    let (v, f) = doc(&a).mesh_faces(id).unwrap();
    assert_eq!((v.len(), f.len()), (4, 2));
    assert_eq!(narwhal_pure_core::mesh_edit::naked_edges(&f).len(), 4);
    typed(&mut a, "Undo\n");
    assert_eq!(doc(&a).mesh_faces(id).unwrap(), seam);
}

/// #1746: nothing within the tolerance reports 0 and records no Undo step — a closed
/// mesh, and two quads under a tolerance below their gap.
#[test]
fn stitch_nothing_reports_zero_without_undo() {
    needs_opennurbs();
    let mut a = app();
    let id = add(&mut a, &cube([0.0; 3], [1.0; 3]));
    select(&mut a, &[id]);
    let before = steps(&a);
    typed(&mut a, "Stitch\n");
    assert!(
        said(&a).ends_with("Stitch: 0 vertices stitched; 0 naked edges remain; nothing changed"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before, "no Undo record");
    assert_eq!(doc(&a).mesh_faces(id).unwrap(), cube([0.0; 3], [1.0; 3]));

    let (qa, qb) = quads_apart();
    let a1 = add(&mut a, &qa);
    let b1 = add(&mut a, &qb);
    select(&mut a, &[a1, b1]);
    let before = steps(&a);
    typed(&mut a, "Stitch 0.000000001\n");
    assert!(
        said(&a).ends_with("Stitch: 0 vertices stitched; 8 naked edges remain; nothing changed"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before, "no Undo record");
    assert_eq!(doc(&a).mesh_faces(a1).unwrap(), qa);
    assert_eq!(doc(&a).mesh_faces(b1).unwrap(), qb);
}

/// #1746: with nothing selected the command asks for meshes, and Tolerance typed at the
/// prompt is taken as the option (not read as an object name, parity B36).
#[test]
fn stitch_asks_for_meshes_and_takes_tolerance_at_the_prompt() {
    needs_opennurbs();
    let mut a = app();
    let (qa, qb) = quads_apart();
    let a1 = add(&mut a, &qa);
    let b1 = add(&mut a, &qb);
    typed(&mut a, "Stitch\n");
    assert_eq!(a.prompt(), "Select meshes to stitch:", "{}", said(&a));
    typed(&mut a, "Tolerance=0.001\n");
    assert!(!said(&a).contains("No object named"), "{}", said(&a));
    assert_eq!(a.prompt(), "Select meshes to stitch:");
    select(&mut a, &[a1, b1]);
    typed(&mut a, "\n");
    assert!(
        said(&a).contains("stitched 2 vertices; 6 naked edges remain"),
        "{}",
        said(&a)
    );
    assert_eq!(ids(&a).len(), 1);
}

/// #1746: a selected non-mesh is refused by name and nothing changes.
#[test]
fn stitch_refuses_a_non_mesh_by_name() {
    needs_opennurbs();
    let mut a = app();
    typed(&mut a, "Point\n9,9,9\n");
    let id = *doc(&a).object_ids().last().unwrap();
    select(&mut a, &[id]);
    let before = steps(&a);
    typed(&mut a, "Stitch 0.001\n");
    assert!(
        said(&a).contains("is not a mesh") && said(&a).ends_with("nothing changed"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before, "no Undo record");
}
