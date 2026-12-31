// SPDX-License-Identifier: GPL-3.0-or-later
//! The face commands #1665-#1670 and DeleteMeshFaces (#1677), in the app.
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::document::Geometry;
use crate::snap;
use narwhal_host_document as hd;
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

/// Twelve triangles of the box of side 1 at x = `o`: bottom, top, then the sides.
fn tri_box(o: f64) -> (Vec<[f64; 3]>, Vec<Face>) {
    let c = [[0., 0.], [1., 0.], [1., 1.], [0., 1.]];
    let v = (0..8)
        .map(|i| {
            let [x, y] = c[i % 4];
            [o + x, y, if i < 4 { 0.0 } else { 1.0 }]
        })
        .collect();
    let quads = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];
    let f = quads
        .iter()
        .flat_map(|q: &[u32; 4]| [[q[0], q[1], q[2], q[2]], [q[0], q[2], q[3], q[3]]])
        .collect();
    (v, f)
}

/// Three squares in a row, the last one 3 wide.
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

fn faces(a: &App, id: hd::Id) -> usize {
    a.history
        .authority
        .as_ref()
        .unwrap()
        .doc
        .mesh_faces(id)
        .unwrap()
        .1
        .len()
}

fn newest(a: &App) -> hd::Id {
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

fn said(a: &App, line: &str) -> bool {
    a.hud.cmd.transcript().iter().any(|t| t == line)
}

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn steps(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

/// Types `line` with nothing selected, then selects the first object and presses Enter.
fn run(a: &mut App, line: &str) {
    a.scene.selected.clear();
    typed(a, line);
    a.scene.selected = vec![0];
    typed(a, "\n");
}

fn click_at(a: &mut App, p: [f64; 3]) {
    let (x, y) = snap::project(a.scene.camera(), p).unwrap();
    a.click(x, y);
}

/// The command took `taken` of the `all` faces of `id` as one Undo step; Undo restores.
fn took(a: &mut App, id: hd::Id, all: usize, taken: usize, before: usize) {
    assert_eq!(a.scene.doc.objects.len(), 2, "{}", last(a));
    assert_eq!((faces(a, newest(a)), faces(a, id)), (taken, all - taken));
    assert_eq!(steps(a), before + 1);
    typed(a, "Undo\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert_eq!(faces(a, id), all);
}

fn nothing(a: &mut App, line: &str, message: &str, before: usize) {
    run(a, line);
    assert_eq!(last(a), message);
    assert_eq!(a.prompt(), "Command:");
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert_eq!(steps(a), before);
}

#[test]
fn connected_faces_of_one_box_of_two_and_of_one_side() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (mut v, mut f) = tri_box(0.0);
    let (w, g) = tri_box(3.0);
    v.extend(w);
    f.extend(g.iter().map(|t| t.map(|k| k + 8)));
    // 0 (the default) is the coplanar faces only; 180 every connected face.
    for (option, taken) in [
        ("", 2),
        ("AngleTolerance=30\n", 2),
        ("AngleTolerance=180\n", 12),
    ] {
        let mut a = app();
        let id = add(&mut a, &v, &f);
        let before = steps(&a);
        a.scene.selected.clear();
        typed(&mut a, "ExtractConnectedMeshFaces\n");
        typed(&mut a, option);
        click_at(&mut a, [0.7, 0.3, 1.0]);
        assert_eq!(a.prompt(), "Command:", "{}", last(&a));
        took(&mut a, id, 24, taken, before);
    }
}

#[test]
fn connected_keeps_its_options_and_can_copy() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (v, f) = tri_box(0.0);
    let id = add(&mut a, &v, &f);
    a.scene.selected.clear();
    typed(&mut a, "ExtractConnectedMeshFaces\nAngleTolerance=200\n");
    assert!(said(
        &a,
        "ExtractConnectedMeshFaces: AngleTolerance must be 0 to 180"
    ));
    typed(&mut a, "AngleTolerance=30\nMakeCopy=Yes\n");
    a.curve_tool_escape();
    typed(&mut a, "ExtractConnectedMeshFaces\n");
    assert_eq!(
        a.prompt(),
        "Select a mesh face ( AngleTolerance=30  Mode=LessThan  MeasureAngle  BorderOnly=No  \
         MakeCopy=Yes ):"
    );
    click_at(&mut a, [0.7, 0.3, 1.0]);
    assert_eq!((faces(&a, newest(&a)), faces(&a, id)), (2, 12));
}

#[test]
fn a_face_listed_twice_is_extracted_once() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (v, mut f) = grid();
    f.push([f[1][1], f[1][0], f[1][3], f[1][2]]);
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    // A preselection answers at once: there is nothing to set.
    a.scene.selected = vec![0];
    typed(&mut a, "ExtractDuplicateMeshFaces\n");
    took(&mut a, id, 4, 1, before);

    let mut a = app();
    let (v, f) = grid();
    add(&mut a, &v, &f);
    let before = steps(&a);
    nothing(
        &mut a,
        "ExtractDuplicateMeshFaces\n",
        "ExtractDuplicateMeshFaces: no duplicate faces",
        before,
    );
}

#[test]
fn the_area_range_takes_the_large_face_and_an_empty_one_nothing() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (v, f) = grid();
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    run(
        &mut a,
        "ExtractMeshFacesByArea\nMinimumArea=2\nMaximumArea=4\n",
    );
    took(&mut a, id, 3, 1, before);
    // The values are kept.
    a.scene.selected.clear();
    typed(&mut a, "ExtractMeshFacesByArea\n");
    assert_eq!(
        a.prompt(),
        "Select meshes to extract faces from ( MinimumArea=2  MaximumArea=4  SelectSmallestFace  \
         SelectLargestFace  RangeFromFace  BorderOnly=No  MakeCopy=No ):"
    );
    typed(&mut a, "MaximumArea=-1\n");
    assert!(said(
        &a,
        "ExtractMeshFacesByArea: MaximumArea must be 0 or more"
    ));
    a.curve_tool_escape();
    let before = steps(&a);
    nothing(
        &mut a,
        "ExtractMeshFacesByArea\nMaximumArea=1.5\n",
        "ExtractMeshFacesByArea: no faces match",
        before,
    );
}

/// MakeCopy ("Extract a copy"): the faces become a new mesh, the mesh keeps all of them,
/// one Undo step; the value is kept for the next run.
#[test]
fn a_filter_can_extract_a_copy() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (v, f) = grid();
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    run(
        &mut a,
        "ExtractMeshFacesByArea\nMakeCopy=Yes\nMinimumArea=2\nMaximumArea=4\n",
    );
    assert_eq!(a.scene.doc.objects.len(), 2, "{}", last(&a));
    assert_eq!((faces(&a, newest(&a)), faces(&a, id)), (1, 3));
    assert_eq!(steps(&a), before + 1);
    a.scene.selected.clear();
    typed(&mut a, "ExtractMeshFacesByEdgeLength\n");
    assert!(a.prompt().ends_with("MakeCopy=Yes ):"), "{}", a.prompt());
    typed(&mut a, "MakeCopy=maybe\n");
    assert!(said(
        &a,
        "ExtractMeshFacesByEdgeLength: MakeCopy must be Yes or No"
    ));
}

#[test]
fn aspect_ratio_takes_the_sliver() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let h = 3f64.sqrt() / 2.0;
    let v = [[0., 0., 0.], [1., 0., 0.], [0.5, h, 0.], [0.5, -0.01, 0.]];
    let id = add(&mut a, &v, &[[0, 1, 2, 2], [1, 0, 3, 3]]);
    let before = steps(&a);
    run(&mut a, "ExtractMeshFacesByAspectRatio\n");
    let (w, _) = a
        .history
        .authority
        .as_ref()
        .unwrap()
        .doc
        .mesh_faces(newest(&a))
        .unwrap();
    assert!(w.iter().any(|p| p[1] < 0.0), "{w:?}");
    took(&mut a, id, 2, 1, before);
    a.scene.selected.clear();
    typed(&mut a, "ExtractMeshFacesByAspectRatio\nAspectRatio=0.5\n");
    assert!(said(
        &a,
        "ExtractMeshFacesByAspectRatio: AspectRatio must be 1 or more"
    ));
}

#[test]
fn draft_angle_of_a_box() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (v, f) = tri_box(0.0);
    // Sides by default, then the bottom, then the sides along x as the pull direction.
    for (line, taken) in [
        ("ExtractMeshFacesByDraftAngle\n", 8),
        (
            "ExtractMeshFacesByDraftAngle\nMinAngle=-90\nMaxAngle=-85\n",
            2,
        ),
    ] {
        let mut a = app();
        a.scene.camera_mut().set_named("Top");
        let id = add(&mut a, &v, &f);
        let before = steps(&a);
        run(&mut a, line);
        assert!(
            a.prompt().contains("Press Enter for the view direction"),
            "{}",
            a.prompt()
        );
        typed(&mut a, "\n");
        took(&mut a, id, 12, taken, before);
    }
    let mut a = app();
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    run(
        &mut a,
        "ExtractMeshFacesByDraftAngle\nMinAngle=85\nMaxAngle=90\n",
    );
    typed(&mut a, "0,0,0\n1,0,0\n");
    let (w, _) = a
        .history
        .authority
        .as_ref()
        .unwrap()
        .doc
        .mesh_faces(newest(&a))
        .unwrap();
    assert!(
        w.iter().all(|p| p[0] == 1.0),
        "the face looking along x: {w:?}"
    );
    took(&mut a, id, 12, 2, before);
}

#[test]
fn edge_length_takes_the_tiny_face_or_the_long_one() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (mut v, mut f) = grid();
    v.push([5.005, 0., 0.]);
    f.push([6, 8, 7, 7]);
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    run(&mut a, "ExtractMeshFacesByEdgeLength\nEdgeLength=0.01\n");
    assert_eq!(faces(&a, newest(&a)), 1);
    took(&mut a, id, 4, 1, before);
    let before = steps(&a);
    run(
        &mut a,
        "ExtractMeshFacesByEdgeLength\nEdgeLength=2\nMode=Longer\n",
    );
    took(&mut a, id, 4, 1, before);
}

#[test]
fn a_curve_is_no_mesh() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n1,0,0\n");
    let before = steps(&a);
    nothing(
        &mut a,
        "ExtractMeshFacesByArea\n",
        "ExtractMeshFacesByArea: no mesh objects\n\
         ExtractMeshFacesByArea: 1 object that is not a mesh ignored",
        before,
    );
}

#[test]
fn delete_mesh_faces_opens_a_closed_box() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (v, f) = tri_box(0.0);
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    a.scene.selected.clear();
    typed(&mut a, "DeleteMeshFaces\n");
    click_at(&mut a, [0.7, 0.3, 1.0]);
    assert_eq!(last(&a), "1 face picked");
    typed(&mut a, "\n");
    assert!(
        last(&a).contains("DeleteMeshFaces: deleted 1 face"),
        "{}",
        last(&a)
    );
    assert!(last(&a).contains("is open"), "{}", last(&a));
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert_eq!((faces(&a, id), steps(&a)), (11, before + 1));
    typed(&mut a, "Undo\n");
    assert_eq!(faces(&a, id), 12);
    // Enter with nothing picked changes nothing.
    let before = steps(&a);
    typed(&mut a, "DeleteMeshFaces\n\n");
    assert_eq!((faces(&a, id), steps(&a)), (12, before));
}

fn camera(a: &mut App, view: &str) {
    a.scene.camera_mut().set_named(view);
}

fn stored_points(a: &App, id: hd::Id) -> Vec<[f64; 3]> {
    a.history
        .authority
        .as_ref()
        .unwrap()
        .doc
        .mesh_faces(id)
        .unwrap()
        .0
}

fn curve_points(a: &App, id: hd::Id) -> Vec<[f64; 3]> {
    let o = a.scene.doc.objects.iter().find(|o| o.id == id.0).unwrap();
    match &o.geometry {
        Geometry::Curve(c) => c
            .cvs
            .chunks_exact(4)
            .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
            .collect(),
        g => panic!("not a curve: {g:?}"),
    }
}

/// Two quads meeting at a ridge along x = 1, 90 degrees apart, both seen from the top.
fn roof() -> (Vec<[f64; 3]>, Vec<Face>) {
    let v = vec![
        [0., 0., 0.],
        [1., 0., 1.],
        [2., 0., 0.],
        [0., 1., 0.],
        [1., 1., 1.],
        [2., 1., 0.],
    ];
    (v, vec![[0, 1, 4, 3], [1, 2, 5, 4]])
}

/// DraftAngle measures from the viewport camera (MEASURED help): in the Front view the
/// faces seen edge-on are the top, bottom and x sides, and the face looking at the camera
/// (y = 0) is 90.
#[test]
fn draft_angle_is_measured_from_the_view() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (v, f) = tri_box(0.0);
    let mut a = app();
    camera(&mut a, "Front");
    // The world Top construction plane: the view, not the CPlane, decides.
    a.scene.camera_mut().cplane = crate::camera::CPLANE_TOP;
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    run(&mut a, "ExtractMeshFacesByDraftAngle\n");
    typed(&mut a, "\n");
    let w = stored_points(&a, newest(&a));
    assert!(
        w.iter().any(|p| p[2] == 1.0),
        "the top is seen edge-on: {w:?}"
    );
    took(&mut a, id, 12, 8, before);
    let before = steps(&a);
    run(
        &mut a,
        "ExtractMeshFacesByDraftAngle\nMinAngle=85\nMaxAngle=90\n",
    );
    typed(&mut a, "\n");
    let w = stored_points(&a, newest(&a));
    assert!(
        w.iter().all(|p| p[1] == 0.0),
        "the face toward the camera: {w:?}"
    );
    took(&mut a, id, 12, 2, before);
}

/// BorderOnly (MEASURED help): polylines of the faces' outline; the mesh keeps its faces.
#[test]
fn border_only_makes_the_outline_and_keeps_the_mesh() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    let (v, f) = grid();
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    run(
        &mut a,
        "ExtractMeshFacesByArea\nBorderOnly=Yes\nMinimumArea=2\nMaximumArea=4\n",
    );
    assert_eq!(
        last(&a),
        "ExtractMeshFacesByArea: created 1 polyline",
        "{}",
        last(&a)
    );
    assert_eq!((a.scene.doc.objects.len(), faces(&a, id)), (2, 3));
    let p = curve_points(&a, newest(&a));
    assert_eq!(p.len(), 5, "{p:?}");
    assert!(p.iter().all(|q| q[0] >= 2.0), "the big square: {p:?}");
    assert_eq!(steps(&a), before + 1);
    // Kept for the next run; Duplicate faces have no BorderOnly.
    a.scene.selected.clear();
    typed(&mut a, "ExtractMeshFacesByEdgeLength\n");
    assert!(a.prompt().contains("BorderOnly=Yes"), "{}", a.prompt());
    a.curve_tool_escape();
    typed(&mut a, "ExtractDuplicateMeshFaces\n");
    assert!(!a.prompt().contains("BorderOnly"), "{}", a.prompt());
}

/// ByArea's face picks: the smallest face sets MinimumArea, a range face +-10%.
#[test]
fn area_values_can_come_from_a_picked_face() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let mut a = app();
    camera(&mut a, "Top");
    let (v, f) = grid();
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    a.scene.selected.clear();
    typed(&mut a, "ExtractMeshFacesByArea\nRangeFromFace\n");
    assert_eq!(a.prompt(), "Select a face for the area range:");
    click_at(&mut a, [3.5, 0.5, 0.0]);
    assert_eq!(
        last(&a),
        "ExtractMeshFacesByArea: MinimumArea=2.7  MaximumArea=3.3"
    );
    assert!(a.prompt().starts_with("Select meshes"), "{}", a.prompt());
    a.scene.selected = vec![0];
    typed(&mut a, "\n");
    took(&mut a, id, 3, 1, before);
    a.scene.selected.clear();
    typed(&mut a, "ExtractMeshFacesByArea\nSelectSmallestFace\n");
    assert_eq!(a.prompt(), "Select the smallest face:");
    click_at(&mut a, [0.5, 0.5, 0.0]);
    assert_eq!(last(&a), "ExtractMeshFacesByArea: MinimumArea=1");
    typed(&mut a, "SelectLargestFace\n");
    click_at(&mut a, [3.5, 0.5, 0.0]);
    assert_eq!(last(&a), "ExtractMeshFacesByArea: MaximumArea=3");
}

/// Connected faces: "Greater than" crosses only the sharper edges; two picked faces give the
/// angle; BorderOnly outlines what would be taken.
#[test]
fn connected_greater_than_measure_and_border() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    let (v, f) = roof();
    let mut a = app();
    camera(&mut a, "Top");
    let id = add(&mut a, &v, &f);
    a.scene.selected.clear();
    typed(&mut a, "ExtractConnectedMeshFaces\nMeasureAngle\n");
    assert_eq!(a.prompt(), "Select the first face to measure the angle:");
    click_at(&mut a, [0.5, 0.5, 0.5]);
    assert_eq!(a.prompt(), "Select the second face:");
    click_at(&mut a, [1.5, 0.5, 0.5]);
    assert_eq!(last(&a), "ExtractConnectedMeshFaces: AngleTolerance=90");
    assert!(a.prompt().contains("AngleTolerance=90 "), "{}", a.prompt());
    // Less than 90 does not cross the 90 degree ridge.
    click_at(&mut a, [0.5, 0.5, 0.5]);
    assert_eq!((faces(&a, newest(&a)), faces(&a, id)), (1, 1));
    typed(&mut a, "Undo\n");
    typed(
        &mut a,
        "ExtractConnectedMeshFaces\nMode=GreaterThan\nAngleTolerance=89\n",
    );
    assert!(a.prompt().contains("Mode=GreaterThan"), "{}", a.prompt());
    click_at(&mut a, [0.5, 0.5, 0.5]);
    assert!(
        last(&a).contains("every face of"),
        "both faces, so not changed: {}",
        last(&a)
    );
    typed(&mut a, "ExtractConnectedMeshFaces\nBorderOnly=Yes\n");
    click_at(&mut a, [0.5, 0.5, 0.5]);
    assert_eq!(last(&a), "ExtractConnectedMeshFaces: created 1 polyline");
    assert_eq!(curve_points(&a, newest(&a)).len(), 7, "around both quads");
    assert_eq!(faces(&a, id), 2);
}

/// -ExtractMeshPart (MEASURED help): by default the part stops at unwelded edges;
/// ExtractWholeDisjointParts takes the touching piece; BorderOnly gives line segments.
#[test]
fn extract_mesh_part_whole_parts_and_border() {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    // Two squares unwelded along x = 1.
    let v = vec![
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [1., 0., 0.],
        [2., 0., 0.],
        [2., 1., 0.],
        [1., 1., 0.],
    ];
    let f: Vec<Face> = vec![[0, 1, 2, 3], [4, 5, 6, 7]];
    let mut a = app();
    camera(&mut a, "Top");
    let id = add(&mut a, &v, &f);
    let before = steps(&a);
    typed(&mut a, "ExtractMeshPart\n");
    assert_eq!(
        a.prompt(),
        "Select a mesh face of the part to extract ( MakeCopy=No  BorderOnly=No  \
         ExtractWholeDisjointParts=No  ExtractToNonManifoldEdges=No ):"
    );
    click_at(&mut a, [0.5, 0.5, 0.0]);
    took(&mut a, id, 2, 1, before);
    typed(&mut a, "ExtractMeshPart\nExtractWholeDisjointParts=Yes\n");
    assert!(!a.prompt().contains("NonManifold"), "{}", a.prompt());
    click_at(&mut a, [0.5, 0.5, 0.0]);
    assert!(last(&a).ends_with("not changed"), "{}", last(&a));
    typed(&mut a, "ExtractMeshPart\nBorderOnly=Yes\n");
    click_at(&mut a, [0.5, 0.5, 0.0]);
    assert_eq!(last(&a), "ExtractMeshPart: created 4 lines");
    assert_eq!((a.scene.doc.objects.len(), faces(&a, id)), (5, 2));
    assert_eq!(curve_points(&a, newest(&a)).len(), 2);
}
