// SPDX-License-Identifier: GPL-3.0-or-later
//! SelMeshEdges (#1912) and Ctrl+Shift mesh-edge sub-object picking, in the app.
use super::mesh_edge_list;
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::document::Geometry;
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

/// The unit box as six quads on eight shared (welded) vertices.
fn welded_box() -> (Vec<[f64; 3]>, Vec<Face>) {
    let c = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    let v = (0..8)
        .map(|i| {
            let [x, y] = c[i % 4];
            [x, y, if i < 4 { 0.0 } else { 1.0 }]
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

/// The same box with each face on its own four vertices: every edge an unwelded seam.
fn unwelded_box() -> (Vec<[f64; 3]>, Vec<Face>) {
    let (v, f) = welded_box();
    let apart = f.iter().flatten().map(|&k| v[k as usize]).collect();
    (
        apart,
        (0..6).map(|k| [0, 1, 2, 3].map(|i| 4 * k + i)).collect(),
    )
}

/// A 3 x 3 grid of quads on z = 0: 24 edges, 12 of them on the rim.
fn grid() -> (Vec<[f64; 3]>, Vec<Face>) {
    let v = (0..16)
        .map(|i| [f64::from(i % 4), f64::from(i / 4), 0.0])
        .collect();
    let f = (0..9)
        .map(|k| {
            let at = k / 3 * 4 + k % 3;
            [at, at + 1, at + 5, at + 4]
        })
        .collect();
    (v, f)
}

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn steps(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

/// SelMeshEdges with `options` typed, the mesh (object 0) then selected and Enter.
fn run(a: &mut App, options: &str) -> String {
    a.scene.selected.clear();
    a.sel_parts.clear();
    typed(a, "SelMeshEdges\n");
    assert_eq!(
        a.prompt(),
        "Select meshes to select edges of ( SelectEdgesBy=BreakAngle  GreaterThan=30  LessThan=180 ):"
    );
    typed(a, options);
    a.scene.selected = vec![0];
    typed(a, "\n");
    last(a)
}

fn picked_edges(a: &App, v: &[[f64; 3]], f: &[Face]) -> Vec<[[f64; 3]; 2]> {
    let list = mesh_edge_list(f);
    assert!(
        a.sel_parts.iter().all(|p| p.1 == PartKind::Edge),
        "{:?}",
        a.sel_parts
    );
    a.sel_parts
        .iter()
        .map(|p| list[p.2 as usize].map(|k| v[k as usize]))
        .collect()
}

#[test]
fn sel_mesh_edges_by_break_angle_selects_the_box_creases_without_undo() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (v, f) = welded_box();
    let mut a = app();
    add(&mut a, &v, &f);
    let before = steps(&a);
    assert_eq!(
        run(&mut a, "GreaterThan=30\n"),
        "SelMeshEdges: 12 mesh edges selected"
    );
    assert_eq!(a.sel_parts.len(), 12);
    let mut got = picked_edges(&a, &v, &f);
    got.sort_by(|x, y| x.partial_cmp(y).unwrap());
    got.dedup();
    assert_eq!(got.len(), 12, "12 different edges");
    assert!(a.scene.selected.is_empty(), "the mesh itself is deselected");
    assert_eq!(steps(&a), before, "selection only: no Undo record");
    // The picked edges are drawn in the sub-object highlight.
    a.sync();
    assert!(a.hud.marks.parts.len() >= 12, "{}", a.hud.marks.parts.len());
    assert_eq!(
        a.part_scene().objects[0]
            .parts
            .iter()
            .filter(|p| p.kind == PartKind::Edge)
            .count(),
        12
    );
    // Every crease is 90 degrees: above 100 none, below 80 none.
    assert_eq!(
        run(&mut a, "GreaterThan=100\n"),
        "SelMeshEdges: 0 mesh edges selected"
    );
    assert!(a.sel_parts.is_empty());
    assert_eq!(
        run(&mut a, "GreaterThan=10\nLessThan=80\n"),
        "SelMeshEdges: 0 mesh edges selected"
    );
    assert_eq!(
        run(&mut a, "GreaterThan=10\nLessThan=90\n"),
        "SelMeshEdges: 12 mesh edges selected"
    );
    // The unwelded rule finds nothing on a welded box.
    assert_eq!(
        run(&mut a, "SelectEdgesBy=Unwelded\n"),
        "SelMeshEdges: 0 mesh edges selected"
    );
    assert_eq!(steps(&a), before);
}

#[test]
fn sel_mesh_edges_unwelded_selects_each_seam_once() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (v, f) = unwelded_box();
    let mut a = app();
    add(&mut a, &v, &f);
    assert_eq!(
        run(&mut a, "SelectEdgesBy=Unwelded\n"),
        "SelMeshEdges: 12 mesh edges selected"
    );
    let mut got: Vec<_> = picked_edges(&a, &v, &f)
        .into_iter()
        .map(|mut e| {
            e.sort_by(|x, y| x.partial_cmp(y).unwrap());
            e
        })
        .collect();
    got.sort_by(|x, y| x.partial_cmp(y).unwrap());
    got.dedup();
    assert_eq!(got.len(), 12, "one per seam place: {got:?}");
    // No two faces share an edge here, so no edge has a break angle; all are naked-free.
    assert_eq!(run(&mut a, ""), "SelMeshEdges: 0 mesh edges selected");
    assert_eq!(
        run(&mut a, "SelectEdgesBy=Naked\n"),
        "SelMeshEdges: 0 mesh edges selected"
    );
}

#[test]
fn sel_mesh_edges_naked_selects_the_rim_of_a_grid() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (v, f) = grid();
    let mut a = app();
    add(&mut a, &v, &f);
    assert_eq!(
        run(&mut a, "SelectEdgesBy=Naked\n"),
        "SelMeshEdges: 12 mesh edges selected"
    );
    let rim = |p: [f64; 3]| p[0] == 0.0 || p[0] == 3.0 || p[1] == 0.0 || p[1] == 3.0;
    for e in picked_edges(&a, &v, &f) {
        assert!(rim(e[0]) && rim(e[1]), "{e:?}");
        // A rim edge runs along the rim: both ends on one side.
        assert!(
            (e[0][0] == e[1][0] && (e[0][0] == 0.0 || e[0][0] == 3.0))
                || (e[0][1] == e[1][1] && (e[0][1] == 0.0 || e[0][1] == 3.0)),
            "{e:?}"
        );
    }
}

#[test]
fn sel_mesh_edges_refuses_bad_options_and_non_meshes() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n1,0,0\n");
    a.scene.selected = vec![0];
    typed(&mut a, "SelMeshEdges\n");
    assert_eq!(last(&a), "SelMeshEdges: no mesh objects");
    assert!(a.sel_parts.is_empty());
    a.scene.selected.clear();
    typed(&mut a, "SelMeshEdges\nSelectEdgesBy=Sideways\n");
    assert_eq!(
        last(&a),
        "SelMeshEdges: SelectEdgesBy must be BreakAngle, Unwelded or Naked"
    );
    typed(&mut a, "GreaterThan=190\n");
    assert_eq!(
        last(&a),
        "SelMeshEdges: GreaterThan must be 0 to 180 degrees"
    );
    typed(&mut a, "LessThan=10\n");
    assert_eq!(
        last(&a),
        "SelMeshEdges: GreaterThan must be less than LessThan"
    );
}

/// Ctrl+Shift click on a mesh edge's middle picks that edge as a sub-object (the mesh
/// not selected, no Undo record, drawn highlighted); a Ctrl+Shift crossing window over
/// one edge's middle picks edges too. A click near a corner still picks the vertex.
#[test]
fn ctrl_shift_click_picks_a_mesh_edge() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (v, f) = grid();
    let mut a = app();
    add(&mut a, &v, &f);
    a.scene
        .camera_mut()
        .zoom_extents([-0.5, -0.5, -0.5], [3.5, 3.5, 0.5]);
    a.sync();
    a.scene.selected.clear();
    let cam = *a.scene.camera();
    let at = |p: [f64; 3]| crate::snap::project(&cam, p).unwrap();
    let before = steps(&a);
    // The edge from (1,1) to (2,1): an interior edge.
    let (x, y) = at([1.5, 1.0, 0.0]);
    a.click_with(x, y, true, true);
    assert!(a.scene.selected.is_empty(), "the mesh is not selected");
    assert_eq!(a.sel_parts.len(), 1, "{:?}", a.sel_parts);
    assert_eq!(
        picked_edges(&a, &v, &f),
        [[[1.0, 1.0, 0.0], [2.0, 1.0, 0.0]]]
    );
    assert!(!a.hud.marks.parts.is_empty(), "the edge is drawn picked");
    assert_eq!(steps(&a), before, "no Undo record");
    // A second Ctrl+Shift click on another edge adds it (away from the Gumball drawn at
    // the picked edge, whose handles point +x and +y).
    let (x, y) = at([0.0, 0.5, 0.0]);
    a.click_with(x, y, true, true);
    assert_eq!(a.sel_parts.len(), 2, "{:?}", a.sel_parts);
    // A vertex beats an edge at a corner.
    a.sel_parts.clear();
    a.sync();
    let (x, y) = at([2.0, 2.0, 0.0]);
    a.click_with(x, y, true, true);
    assert_eq!(a.sel_parts.len(), 1);
    assert_eq!(a.sel_parts[0].1, PartKind::Vertex);
    // A Ctrl+Shift window wholly around the edge (0,0)-(1,0) and nothing else.
    a.sel_parts.clear();
    a.sync();
    // The screen box of the window's four corners (the view is a perspective).
    let corners =
        [[-0.1, -0.1], [1.1, -0.1], [1.1, 0.1], [-0.1, 0.1]].map(|[x, y]| at([x, y, 0.0]));
    let (lo, hi) = corners
        .iter()
        .fold(([f64::MAX; 2], [f64::MIN; 2]), |(lo, hi), p| {
            (
                [lo[0].min(p.0), lo[1].min(p.1)],
                [hi[0].max(p.0), hi[1].max(p.1)],
            )
        });
    a.press_with(lo[0], lo[1], true, true);
    a.release(hi[0], hi[1]);
    let edges: Vec<_> = a
        .sel_parts
        .iter()
        .filter(|p| p.1 == PartKind::Edge)
        .collect();
    assert_eq!(edges.len(), 1, "{:?}", a.sel_parts);
    let list = mesh_edge_list(&f);
    assert_eq!(
        list[edges[0].2 as usize].map(|k| v[k as usize]),
        [[0.0; 3], [1.0, 0.0, 0.0]]
    );
    assert_eq!(steps(&a), before);
}

/// SelEdgeLoop (#1911) on a 3 x 3 grid: picking an interior row edge selects its whole
/// row (it stops at the rim); a second pick adds a column; Enter keeps them, no Undo.
#[test]
fn sel_edge_loop_picks_the_row_through_an_edge() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (v, f) = grid();
    let mut a = app();
    add(&mut a, &v, &f);
    a.scene
        .camera_mut()
        .zoom_extents([-0.5, -0.5, -0.5], [3.5, 3.5, 0.5]);
    a.sync();
    a.scene.selected.clear();
    let before = steps(&a);
    typed(&mut a, "SelEdgeLoop\n");
    assert_eq!(
        a.prompt(),
        "Select mesh edges of loops. Press Enter when done:"
    );
    let cam = *a.scene.camera();
    let at = |p: [f64; 3]| crate::snap::project(&cam, p).unwrap();
    let (x, y) = at([1.5, 1.0, 0.0]);
    a.click(x, y);
    assert_eq!(last(&a), "3 mesh edges picked");
    let mut row = picked_edges(&a, &v, &f);
    row.sort_by(|p, q| p.partial_cmp(q).unwrap());
    assert_eq!(
        row,
        [
            [[0.0, 1.0, 0.0], [1.0, 1.0, 0.0]],
            [[1.0, 1.0, 0.0], [2.0, 1.0, 0.0]],
            [[2.0, 1.0, 0.0], [3.0, 1.0, 0.0]],
        ]
    );
    let (x, y) = at([2.0, 2.5, 0.0]);
    a.click(x, y);
    assert_eq!(last(&a), "6 mesh edges picked");
    typed(&mut a, "\n");
    assert_eq!(last(&a), "SelEdgeLoop: 6 mesh edges selected");
    assert_eq!(a.prompt(), "Command:");
    assert_eq!(a.sel_parts.len(), 6);
    assert!(a.scene.selected.is_empty());
    assert_eq!(steps(&a), before, "selection only: no Undo record");
    // A rim edge is a loop of one: its ends are on naked edges.
    a.sel_parts.clear();
    typed(&mut a, "SelEdgeLoop\n");
    let (x, y) = at([0.5, 0.0, 0.0]);
    a.click(x, y);
    assert_eq!(last(&a), "1 mesh edge picked");
}
