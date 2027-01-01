// SPDX-License-Identifier: GPL-3.0-or-later
//! CollapseMeshFace(s), Unweld(Edge) and WeldEdge, typed and clicked as a user does.
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_edit::Face;

const BOX: [[f64; 3]; 8] = [
    [0., 0., 0.],
    [2., 0., 0.],
    [2., 3., 0.],
    [0., 3., 0.],
    [0., 0., 4.],
    [2., 0., 4.],
    [2., 3., 4.],
    [0., 3., 4.],
];
const BOX_FACES: [Face; 6] = [
    [0, 3, 2, 1],
    [4, 5, 6, 7],
    [0, 1, 5, 4],
    [1, 2, 6, 5],
    [2, 3, 7, 6],
    [3, 0, 4, 7],
];
const STRIP: [[f64; 3]; 6] = [
    [0., 0., 0.],
    [4., 0., 0.],
    [4., 4., 0.],
    [0., 4., 0.],
    [8., 0., 0.],
    [8., 4., 0.],
];
const STRIP_FACES: [Face; 2] = [[0, 1, 2, 3], [1, 4, 5, 2]];

/// A 3 by 3 plate of quads whose middle one is small (a tenth wide).
fn grid() -> (Vec<[f64; 3]>, Vec<Face>) {
    let at = [0.0, 3.0, 3.1, 6.0];
    let v = (0..16).map(|i| [at[i % 4], at[i / 4], 0.0]).collect();
    let f = [0, 1, 2, 4, 5, 6, 8, 9, 10]
        .map(|i| [i, i + 1, i + 5, i + 4])
        .to_vec();
    (v, f)
}

fn add(a: &mut App, vertices: &[[f64; 3]], faces: &[Face]) -> hd::Id {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    a.ensure_authority().unwrap();
    a.history.authority.as_mut().unwrap().pending_archive =
        Some(hd::build::mesh(vertices, faces).unwrap());
    let g = Geometry::Mesh {
        vertices: vertices.to_vec(),
        triangles: crate::app::meshcmds::drawn(faces),
    };
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

fn stored(a: &App, id: hd::Id) -> (Vec<[f64; 3]>, Vec<Face>) {
    let doc = &a.history.authority.as_ref().unwrap().doc;
    doc.mesh_faces(id).unwrap()
}

fn undos(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

fn said(a: &App, what: &str) -> bool {
    a.hud.cmd.transcript().iter().any(|l| l.contains(what))
}

fn click_at(a: &mut App, p: [f64; 3]) {
    let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
    a.click(x, y);
}

/// One Undo step was recorded and it restores `before`.
fn one_step(a: &mut App, id: hd::Id, before: (Vec<[f64; 3]>, Vec<Face>), steps: usize) {
    assert_eq!(undos(a), steps + 1);
    typed(a, "Undo\n");
    assert_eq!(stored(a, id), before);
}

/// The grid after its middle quad collapsed to its centre: 8 faces, four of them
/// triangles, the other vertices where they were.
fn check_middle_collapsed(a: &App, id: hd::Id) {
    let (v, f) = stored(a, id);
    assert_eq!((v.len(), f.len()), (13, 8), "{f:?}");
    assert_eq!(f.iter().filter(|f| f[2] == f[3]).count(), 4);
    let (old, _) = grid();
    let moved: Vec<_> = v
        .iter()
        .filter(|p| {
            !old.iter()
                .any(|q| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-5))
        })
        .collect();
    assert_eq!(moved.len(), 1, "{v:?}");
    assert!((moved[0][0] - 3.05).abs() < 1e-5 && (moved[0][1] - 3.05).abs() < 1e-5);
}

#[test]
fn collapse_mesh_face_takes_the_picked_face() {
    let mut a = app();
    let (v, f) = grid();
    let id = add(&mut a, &v, &f);
    a.scene.selected.clear();
    let (before, steps) = (stored(&a, id), undos(&a));
    typed(&mut a, "CollapseMeshFace\n");
    assert_eq!(
        a.prompt(),
        "Select mesh faces to collapse. Press Enter when done:"
    );
    click_at(&mut a, [3.05, 3.05, 0.0]);
    assert!(said(&a, "1 face picked"));
    typed(&mut a, "\n");
    check_middle_collapsed(&a, id);
    one_step(&mut a, id, before, steps);
}

#[test]
fn collapse_by_area_takes_only_the_tiny_face() {
    let mut a = app();
    let (v, f) = grid();
    let id = add(&mut a, &v, &f);
    a.scene.selected = vec![0];
    let (before, steps) = (stored(&a, id), undos(&a));
    typed(&mut a, "CollapseMeshFacesByArea\nMaximumArea=0.000001\n\n");
    assert!(said(&a, "no face of"));
    assert_eq!(undos(&a), steps);
    a.scene.selected = vec![0];
    typed(&mut a, "CollapseMeshFacesByArea\n0.02\n\n");
    check_middle_collapsed(&a, id);
    one_step(&mut a, id, before, steps);
}

#[test]
fn collapse_by_edge_length_and_aspect_ratio() {
    // Two good triangles-worth of quad and one short, thin face beside them.
    let v = [
        [0., 0., 0.],
        [4., 0., 0.],
        [4., 4., 0.],
        [0., 4., 0.],
        [4.1, 0., 0.],
        [4.1, 4., 0.],
        [8., 0., 0.],
        [8., 4., 0.],
    ];
    let f = [[0, 1, 2, 3], [1, 4, 5, 2], [4, 6, 7, 5]];
    for cmd in [
        "CollapseMeshFacesByEdgeLength\nEdgeLength=0.5\n\n",
        "CollapseMeshFacesByAspectRatio\nAspectRatio=10\n\n",
    ] {
        let mut a = app();
        let id = add(&mut a, &v, &f);
        a.scene.selected = vec![0];
        let (before, steps) = (stored(&a, id), undos(&a));
        typed(&mut a, cmd);
        let (w, g) = stored(&a, id);
        // The thin face goes to its centre; its neighbours become triangles.
        assert_eq!((w.len(), g.len()), (5, 2), "{cmd}: {g:?}");
        assert!(g.iter().all(|f| f[2] == f[3]));
        assert!(w.iter().any(|p| (p[0] - 4.05).abs() < 1e-5), "{w:?}");
        one_step(&mut a, id, before, steps);
    }
    let mut a = app();
    add(&mut a, &v, &f);
    a.scene.selected = vec![0];
    let steps = undos(&a);
    // Longer than 3.9: every face qualifies and nothing would be left.
    typed(
        &mut a,
        "CollapseMeshFacesByEdgeLength\nEdgeLength=3.9\nMode=Longer\n\n",
    );
    assert!(said(&a, "no face"), "{:?}", a.hud.cmd.transcript());
    assert_eq!(undos(&a), steps);
}

#[test]
fn unweld_box_at_thirty_degrees_gives_twenty_four() {
    let mut a = app();
    let id = add(&mut a, &BOX, &BOX_FACES);
    a.scene.selected = vec![0];
    let (before, steps) = (stored(&a, id), undos(&a));
    typed(&mut a, "Unweld\nAngle=120\n\n");
    assert!(said(&a, "no vertex of"));
    assert_eq!(undos(&a), steps);
    a.scene.selected = vec![0];
    typed(&mut a, "Unweld\nAngle=30\n\n");
    let (v, f) = stored(&a, id);
    assert_eq!((v.len(), f.len()), (24, 6));
    for (old, new) in BOX_FACES.iter().zip(&f) {
        assert_eq!(old.map(|k| BOX[k as usize]), new.map(|k| v[k as usize]));
    }
    one_step(&mut a, id, before, steps);
}

#[test]
fn unweld_edge_and_weld_edge_are_inverse() {
    let mut a = app();
    let id = add(&mut a, &STRIP, &STRIP_FACES);
    a.scene.selected.clear();
    let (before, steps) = (stored(&a, id), undos(&a));
    typed(&mut a, "WeldEdge\n");
    click_at(&mut a, [4.0, 2.0, 0.0]);
    typed(&mut a, "\n");
    assert!(said(&a, "no other vertices"));
    assert_eq!(undos(&a), steps);
    typed(&mut a, "UnweldEdge\n");
    assert_eq!(
        a.prompt(),
        "Select mesh edges to unweld. Press Enter when done:"
    );
    click_at(&mut a, [4.0, 2.0, 0.0]);
    assert!(said(&a, "1 edge picked"));
    typed(&mut a, "\n");
    let unwelded = stored(&a, id);
    assert_eq!((unwelded.0.len(), unwelded.1.len()), (8, 2));
    assert_eq!(undos(&a), steps + 1);
    typed(&mut a, "WeldEdge\n");
    click_at(&mut a, [4.0, 2.0, 0.0]);
    typed(&mut a, "\n");
    let welded = stored(&a, id);
    assert_eq!((welded.0.len(), welded.1.len()), (6, 2));
    for (old, new) in STRIP_FACES.iter().zip(&welded.1) {
        assert_eq!(
            old.map(|k| STRIP[k as usize]),
            new.map(|k| welded.0[k as usize])
        );
    }
    assert_eq!(undos(&a), steps + 2);
    typed(&mut a, "Undo\nUndo\n");
    assert_eq!(stored(&a, id), before);
}

#[test]
fn bad_answers_and_other_objects_are_refused() {
    let mut a = app();
    let id = add(&mut a, &BOX, &BOX_FACES);
    let line = Geometry::Curve(crate::geom::polyline(&[[0.; 3], [1., 0., 0.]]));
    a.history.add(&mut a.scene.doc, line).unwrap();
    a.scene.rebuild();
    a.scene.selected = vec![0];
    let (before, steps) = (stored(&a, id), undos(&a));
    typed(&mut a, "Unweld\n");
    for (answer, says) in [
        ("200", "Angle must be 0 to 180"),
        ("ModifyNormals=maybe", "ModifyNormals must be Yes or No"),
        ("banana", "Unknown answer \"banana\""),
    ] {
        typed(&mut a, &format!("{answer}\n"));
        assert!(said(&a, says), "{answer}: {:?}", a.hud.cmd.transcript());
        assert!(a.crv_tool.is_some());
    }
    a.curve_tool_cancel();
    assert_eq!((stored(&a, id), undos(&a)), (before, steps));
    a.scene.selected = vec![1];
    typed(&mut a, "CollapseMeshFacesByArea\n\n");
    assert!(said(&a, "is not a mesh; not changed"));
    assert_eq!(undos(&a), steps);
}

/// UnweldVertex (#1914): the picked corner (4,4) that both strip quads share becomes
/// two vertices, one per face, in ONE Undo step on the same object; the other shared
/// corner (4,0) stays welded. A Ctrl+Shift picked vertex runs at once; a vertex only one
/// face uses changes nothing.
#[test]
fn unweld_vertex_splits_only_the_picked_vertex() {
    let mut a = app();
    let id = add(&mut a, &STRIP, &STRIP_FACES);
    a.scene.selected.clear();
    let (before, steps) = (stored(&a, id), undos(&a));
    typed(&mut a, "UnweldVertex\n");
    assert_eq!(
        a.prompt(),
        "Select mesh vertices to unweld. Press Enter when done ( ModifyNormals=Yes ):"
    );
    typed(&mut a, "ModifyNormals=No\n");
    assert!(a.prompt().contains("ModifyNormals=No"), "{}", a.prompt());
    click_at(&mut a, [4.0, 4.0, 0.0]);
    assert!(said(&a, "1 vertex picked"));
    typed(&mut a, "\n");
    let (v, f) = stored(&a, id);
    assert_eq!((v.len(), f.len()), (7, 2), "{f:?}");
    for (old, new) in STRIP_FACES.iter().zip(&f) {
        assert_eq!(old.map(|k| STRIP[k as usize]), new.map(|k| v[k as usize]));
    }
    assert_ne!(f[0][2], f[1][3], "the picked corner is no longer shared");
    assert_eq!(f[0][1], f[1][0], "the other corner stays shared");
    one_step(&mut a, id, before.clone(), steps);
    a.sel_parts = vec![(
        u128::from_le_bytes(id.0),
        narwhal_host_select::PartKind::Vertex,
        1,
    )];
    typed(&mut a, "UnweldVertex\n");
    let (v, f) = stored(&a, id);
    assert_eq!(v.len(), 7);
    assert_ne!(f[0][1], f[1][0], "the preselected vertex split at once");
    typed(&mut a, "Undo\n");
    a.sel_parts = vec![(
        u128::from_le_bytes(id.0),
        narwhal_host_select::PartKind::Vertex,
        0,
    )];
    typed(&mut a, "UnweldVertex\n");
    assert!(said(&a, "no picked vertex of"));
    assert_eq!(stored(&a, id), before);
}
