// SPDX-License-Identifier: GPL-3.0-or-later
//! SelConnectedMeshFaces (#1686) and SelNakedMeshEdgePt (#1687), in the app.
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::document::Geometry;
use crate::snap;
use narwhal_host_document as hd;
use narwhal_host_select::PartKind;
use narwhal_pure_core::mesh_edit::Face;

fn add(a: &mut App, v: &[[f64; 3]], f: &[Face]) -> hd::Id {
    a.ensure_authority().unwrap();
    a.history.authority.as_mut().unwrap().pending_archive = Some(hd::build::mesh(v, f).unwrap());
    let g = Geometry::Mesh {
        vertices: v.to_vec(),
        triangles: crate::app::meshcmds::drawn(f),
    };
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

/// Six quads of the box of side 1 at x = `o`.
fn quad_box(o: f64) -> (Vec<[f64; 3]>, Vec<Face>) {
    let c = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    let v = (0..8)
        .map(|i| {
            let [x, y] = c[i % 4];
            [o + x, y, if i < 4 { 0.0 } else { 1.0 }]
        })
        .collect();
    let f = vec![
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];
    (v, f)
}

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn steps(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

fn click_at(a: &mut App, p: [f64; 3]) {
    let (x, y) = snap::project(a.scene.camera(), p).unwrap();
    a.click(x, y);
}

fn picked(a: &App, kind: PartKind) -> Vec<u32> {
    assert!(a.sel_parts.iter().all(|p| p.1 == kind), "{:?}", a.sel_parts);
    a.sel_parts.iter().map(|p| p.2).collect()
}

#[test]
fn connected_faces_are_sub_selected_without_an_undo_step() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (mut v, mut f) = quad_box(0.0);
    let (w, g) = quad_box(3.0);
    v.extend(w);
    f.extend(g.iter().map(|t| t.map(|k| k + 8)));
    for (option, want) in [
        // 0 (the default): the coplanar faces only; 180: every connected face.
        ("", vec![1]),
        ("AngleTolerance=30\n", vec![1]),
        ("AngleTolerance=180\n", vec![0, 1, 2, 3, 4, 5]),
    ] {
        let mut a = app();
        add(&mut a, &v, &f);
        let before = steps(&a);
        a.scene.selected.clear();
        typed(&mut a, "SelConnectedMeshFaces\n");
        assert_eq!(a.prompt(), "Select a mesh face ( AngleTolerance=0 ):");
        typed(&mut a, option);
        click_at(&mut a, [0.7, 0.3, 1.0]);
        assert_eq!(a.prompt(), "Command:", "{}", last(&a));
        assert_eq!(picked(&a, PartKind::Face), want);
        assert_eq!(steps(&a), before);
        // Each picked face is drawn: its quad outline and two triangles.
        let scene = a.part_scene();
        let parts = &scene.objects[0].parts;
        let faces: Vec<_> = parts.iter().filter(|p| p.kind == PartKind::Face).collect();
        assert_eq!(faces.len(), want.len());
        assert!(faces
            .iter()
            .all(|p| p.display.triangles.len() == 2 && p.display.polylines[0].len() == 5));
    }
}

/// The sub-selected faces are what DeleteFaces takes; the Delete key names the command.
#[test]
fn sub_selected_mesh_faces_are_deleted_by_delete_faces() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (v, f) = quad_box(0.0);
    let id = add(&mut a, &v, &f);
    a.scene.selected.clear();
    typed(&mut a, "SelConnectedMeshFaces\nAngleTolerance=30\n");
    click_at(&mut a, [0.7, 0.3, 1.0]);
    typed(&mut a, "Delete\n");
    assert!(
        a.hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("mesh faces are deleted with DeleteMeshFaces")),
        "{:?}",
        a.hud.cmd.transcript()
    );
    typed(&mut a, "DeleteFaces\n");
    let doc = &a.history.authority.as_ref().unwrap().doc;
    assert_eq!(doc.mesh_faces(id).unwrap().1.len(), 5, "{}", last(&a));
}

/// A 3 x 3 grid of quads: the 12 rim vertices, not the four inner ones. A seam that is
/// only unwelded (coincident vertices) is not naked.
#[test]
fn naked_mesh_points_are_the_rim_vertices() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let v: Vec<_> = (0..16)
        .map(|i| [f64::from(i % 4), f64::from(i / 4), 0.0])
        .collect();
    let f: Vec<Face> = (0..9)
        .map(|k| {
            let at = k / 3 * 4 + k % 3;
            [at, at + 1, at + 5, at + 4]
        })
        .collect();
    let mut a = app();
    add(&mut a, &v, &f);
    let before = steps(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "SelNakedMeshEdgePt\n");
    assert_eq!(
        last(&a),
        "SelNakedMeshEdgePt: 12 mesh vertices selected",
        "{:?}",
        a.hud.cmd.transcript()
    );
    assert_eq!(
        picked(&a, PartKind::Vertex),
        [0, 1, 2, 3, 4, 7, 8, 11, 12, 13, 14, 15]
    );
    assert!(a.scene.selected.is_empty());
    assert_eq!(steps(&a), before);

    // A box whose faces each have their own vertices: unwelded seams everywhere and no
    // naked edge. The meshes are asked for when none is selected.
    let (v, f) = quad_box(0.0);
    let apart: Vec<_> = f.iter().flatten().map(|&k| v[k as usize]).collect();
    let faces: Vec<Face> = (0..6).map(|k| [0, 1, 2, 3].map(|i| 4 * k + i)).collect();
    let mut a = app();
    add(&mut a, &apart, &faces);
    a.scene.selected.clear();
    typed(&mut a, "SelNakedMeshEdgePt\n");
    assert_eq!(a.prompt(), "Select meshes:");
    a.scene.selected = vec![0];
    typed(&mut a, "\n");
    assert_eq!(last(&a), "SelNakedMeshEdgePt: 0 mesh vertices selected");
    assert!(a.sel_parts.is_empty());
}

#[test]
fn naked_mesh_points_refuse_what_is_not_a_mesh() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n1,0,0\n");
    a.scene.selected = vec![0];
    typed(&mut a, "SelNakedMeshEdgePt\n");
    assert_eq!(last(&a), "SelNakedMeshEdgePt: no mesh objects");
    assert!(a.sel_parts.is_empty());
}

/// Three quads along x: areas 1, 1 and 3 (the last from x = 2 to 5).
fn grid() -> (Vec<[f64; 3]>, Vec<Face>) {
    let mut v = Vec::new();
    for x in [0., 1., 2., 5.] {
        v.push([x, 0., 0.]);
        v.push([x, 1., 0.]);
    }
    let f = (0..3)
        .map(|k| [2 * k, 2 * k + 2, 2 * k + 3, 2 * k + 1])
        .collect();
    (v, f)
}

/// Runs `line` with nothing selected, then picks the first object with Enter.
fn run_on_first(a: &mut App, line: &str) {
    a.scene.selected.clear();
    typed(a, line);
    a.scene.selected = vec![0];
    typed(a, "\n");
}

/// The SelMeshFacesBy* commands change nothing: no Undo step, no new object, the mesh
/// keeps every face and is deselected for its parts.
fn selected_only(a: &App, id: hd::Id, all: usize, before: usize) {
    assert_eq!(a.prompt(), "Command:", "{}", last(a));
    assert_eq!(steps(a), before);
    assert_eq!(a.scene.doc.objects.len(), 1);
    let doc = &a.history.authority.as_ref().unwrap().doc;
    assert_eq!(doc.mesh_faces(id).unwrap().1.len(), all);
    assert!(a.scene.selected.is_empty());
}

#[test]
fn faces_are_sub_selected_by_area() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (v, f) = grid();
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    a.scene.selected.clear();
    typed(&mut a, "SelMeshFacesByArea\n");
    assert_eq!(
        a.prompt(),
        "Select meshes to select faces of ( MinimumArea=0  MaximumArea=1  SelectSmallestFace  \
         SelectLargestFace  RangeFromFace ):"
    );
    a.curve_tool_escape();
    run_on_first(&mut a, "SelMeshFacesByArea\nMinimumArea=2\nMaximumArea=4\n");
    assert_eq!(picked(&a, PartKind::Face), vec![2]);
    assert_eq!(last(&a), "SelMeshFacesByArea: 1 mesh face selected");
    selected_only(&a, id, 3, before);
    run_on_first(
        &mut a,
        "SelMeshFacesByArea\nMinimumArea=0\nMaximumArea=1.5\n",
    );
    assert_eq!(picked(&a, PartKind::Face), vec![0, 1]);
    selected_only(&a, id, 3, before);
}

#[test]
fn long_thin_faces_are_sub_selected_by_aspect_ratio() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let h = 3f64.sqrt() / 2.0;
    let v = [[0., 0., 0.], [1., 0., 0.], [0.5, h, 0.], [0.5, -0.01, 0.]];
    let id = add(&mut a, &v, &[[0, 1, 2, 2], [1, 0, 3, 3]]);
    let before = steps(&a);
    run_on_first(&mut a, "SelMeshFacesByAspectRatio\n");
    assert_eq!(picked(&a, PartKind::Face), vec![1]);
    selected_only(&a, id, 2, before);
}

#[test]
fn faces_are_sub_selected_by_edge_length() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (mut v, mut f) = grid();
    v.push([5.005, 0., 0.]);
    f.push([6, 8, 7, 7]);
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    run_on_first(&mut a, "SelMeshFacesByEdgeLength\nEdgeLength=0.01\n");
    assert_eq!(picked(&a, PartKind::Face), vec![3]);
    selected_only(&a, id, 4, before);
    run_on_first(
        &mut a,
        "SelMeshFacesByEdgeLength\nEdgeLength=2\nMode=Longer\n",
    );
    assert_eq!(picked(&a, PartKind::Face), vec![2]);
    selected_only(&a, id, 4, before);
    run_on_first(
        &mut a,
        "SelMeshFacesByEdgeLength\nEdgeLength=9\nMode=Shorter\n",
    );
    assert_eq!(picked(&a, PartKind::Face), vec![0, 1, 2, 3]);
}

#[test]
fn faces_are_sub_selected_by_draft_angle() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (v, f) = quad_box(0.0);
    let mut a = app();
    a.scene.camera_mut().set_named("Top");
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    run_on_first(&mut a, "SelMeshFacesByDraftAngle\n");
    assert!(
        a.prompt().contains("Press Enter for the view direction"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "\n");
    // Seen from the top the four sides are at 0 degrees.
    assert_eq!(picked(&a, PartKind::Face), vec![2, 3, 4, 5]);
    selected_only(&a, id, 6, before);
    run_on_first(
        &mut a,
        "SelMeshFacesByDraftAngle\nMinAngle=85\nMaxAngle=90\n",
    );
    typed(&mut a, "0,0,0\n1,0,0\n");
    // The face looking along x.
    assert_eq!(picked(&a, PartKind::Face), vec![3]);
    selected_only(&a, id, 6, before);
}

#[test]
fn a_filter_with_no_match_selects_nothing() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (v, f) = grid();
    add(&mut a, &v, &f);
    run_on_first(
        &mut a,
        "SelMeshFacesByArea\nMinimumArea=10\nMaximumArea=20\n",
    );
    assert_eq!(last(&a), "SelMeshFacesByArea: no faces match");
    assert!(a.sel_parts.is_empty());
}

/// SelMeshPart (#1931): the faces reached across welded edges only. Two boxes in one mesh
/// give the picked box; a top unwelded from its sides is a part of its own; a fully welded
/// box is one part. Nothing is recorded for Undo.
#[test]
fn sel_mesh_part_stops_at_naked_and_unwelded_edges() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let run = |v: &[[f64; 3]], f: &[Face], at: [f64; 3]| {
        let mut a = app();
        add(&mut a, v, f);
        let before = steps(&a);
        a.scene.selected.clear();
        typed(&mut a, "SelMeshPart\n");
        assert_eq!(a.prompt(), "Select a mesh face of the part to select:");
        click_at(&mut a, at);
        assert_eq!(a.prompt(), "Command:", "{}", last(&a));
        assert_eq!(steps(&a), before);
        assert!(a.scene.selected.is_empty());
        (picked(&a, PartKind::Face), last(&a))
    };
    // Two boxes as one object.
    let (mut v, mut f) = quad_box(0.0);
    let (w, g) = quad_box(3.0);
    v.extend(w);
    f.extend(g.iter().map(|t| t.map(|k| k + 8)));
    let (got, said) = run(&v, &f, [0.7, 0.3, 1.0]);
    assert_eq!(got, vec![0, 1, 2, 3, 4, 5]);
    assert_eq!(said, "SelMeshPart: 6 mesh faces selected");
    assert_eq!(run(&v, &f, [3.7, 0.3, 1.0]).0, vec![6, 7, 8, 9, 10, 11]);
    // The top (face 1) on vertices of its own at the same places.
    let (mut v, mut f) = quad_box(0.0);
    let top: Vec<[f64; 3]> = (4..8).map(|k| v[k]).collect();
    v.extend(top);
    f[1] = [8, 9, 10, 11];
    assert_eq!(run(&v, &f, [0.7, 0.3, 1.0]).0, vec![1]);
    assert_eq!(run(&v, &f, [0.5, 0.0, 0.5]).0, vec![0, 2, 3, 4, 5]);
}
