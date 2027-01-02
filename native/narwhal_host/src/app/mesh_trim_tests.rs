// SPDX-License-Identifier: GPL-3.0-or-later
//! MeshTrim (#1744) in the app: the acceptance tests of the issue, and what a trim keeps.
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::document::Geometry;
use crate::snap;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_split::area;

const PLANE: &str = "MeshPlane\nXCount=4\nYCount=3\n0,0,0\n4,3,0\n";

fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}

fn steps(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

fn view(a: &mut App, name: &str) {
    a.scene.active = (a.scene.views.iter().position(|v| v.name == name)).expect(name);
    a.scene.camera_mut().parallel = true;
}

/// The mesh among the objects: its id and its stored vertices and faces.
fn mesh(a: &App) -> (hd::Id, Vec<[f64; 3]>, Vec<[u32; 4]>) {
    let o = (a.scene.doc.objects.iter())
        .find(|o| matches!(o.geometry, Geometry::Mesh { .. }))
        .expect("a mesh");
    let id = hd::Id(o.id);
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let (v, f) = doc.mesh_faces(id).unwrap();
    (id, v, f)
}

fn mesh_area(a: &App) -> f64 {
    let (_, v, f) = mesh(a);
    area(&v, &crate::app::meshcmds::drawn(&f))
}

/// MeshTrim of object 0 with `cutters`, up to the question for the part.
fn cut(a: &mut App, cutters: &[u32]) {
    a.scene.selected = vec![0];
    typed(a, "MeshTrim\n");
    assert_eq!(
        a.prompt(),
        "Select cutting objects. Press Enter when done ( DeleteInput=No ):"
    );
    a.scene.selected = cutters.to_vec();
    typed(a, "\n");
}

/// The plane 4 x 3 of unit squares and a line through its middle (y = 1.5), from the top.
fn plane_and_line() -> App {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    typed(&mut a, PLANE);
    typed(&mut a, "Line\n-1,1.5,7\n5,1.5,7\n");
    view(&mut a, "Top");
    a
}

/// The issue's first test: half the area remains. The mesh is the same object, in one step
/// that Undo takes back; the squares beside the cut are the ones they were.
#[test]
fn mesh_trim_by_a_line_through_the_middle_leaves_half() {
    let mut a = plane_and_line();
    let (id, v0, f0) = mesh(&a);
    let before = steps(&a);
    cut(&mut a, &[1]);
    assert_eq!(a.prompt(), "Pick the part to delete ( DeleteInput=No ):");
    // The cut is shown: 4 long.
    let long: f64 = (a.curve_tool_wires(None).iter())
        .map(|w| (w[0][0] - w[1][0]).abs())
        .sum();
    assert!((long - 4.0).abs() < 1e-9, "{long}");
    typed(&mut a, "1,0.5,0\n");
    assert_eq!(a.prompt(), "Command:");
    assert!(said(&a).ends_with("'"), "{}", said(&a));
    assert!(said(&a).contains("MeshTrim: trimmed '"), "{}", said(&a));
    assert!((mesh_area(&a) - 6.0).abs() < 1e-9);
    let (now, v, f) = mesh(&a);
    assert_eq!((now, a.scene.doc.objects.len()), (id, 2));
    assert_eq!(steps(&a), before + 1);
    assert!(v.iter().all(|p| p[1] > 1.5 - 1e-9), "the lower half went");
    // The four squares of the top row, each by its corners.
    let squares = |v: &[[f64; 3]], f: &[[u32; 4]]| -> Vec<[[f64; 3]; 4]> {
        (f.iter().filter(|f| f[2] != f[3]))
            .map(|f| f.map(|i| v[i as usize]))
            .filter(|q| q.iter().all(|p| p[1] >= 2.0))
            .collect()
    };
    assert_eq!(squares(&v, &f).len(), 4);
    assert_eq!(squares(&v, &f), squares(&v0, &f0));
    typed(&mut a, "Undo\n");
    assert_eq!(mesh(&a), (id, v0, f0));
    typed(&mut a, "Redo\n");
    assert!((mesh_area(&a) - 6.0).abs() < 1e-9);
}

/// The issue's second test: a cutter beside the mesh is refused, without an Undo step.
#[test]
fn mesh_trim_refuses_a_cutter_that_does_not_cross_the_mesh() {
    let mut a = plane_and_line();
    typed(&mut a, "Line\n-1,3.5,0\n5,3.5,0\n");
    typed(&mut a, "Line\n-1,2.5,0\n2,2.5,0\n");
    let before = steps(&a);
    // Beside it; and a line that ends on it divides nothing.
    for k in [2, 3] {
        cut(&mut a, &[k]);
        assert!(
            said(&a).ends_with("do not cut the mesh into parts; nothing changed"),
            "{}",
            said(&a)
        );
        assert_eq!(a.prompt(), "Command:");
        assert_eq!((mesh_area(&a), steps(&a)), (12.0, before));
    }
}

/// A click deletes the part under it: of a mesh box cut at half its height, seen from the
/// front, the lower part, with the side at the back.
#[test]
fn mesh_trim_deletes_the_part_that_is_clicked() {
    let mut a = app();
    typed(
        &mut a,
        "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n4,5,0\n3\n",
    );
    typed(&mut a, "Line\n-1,-9,1\n5,-9,1\n");
    view(&mut a, "Front");
    cut(&mut a, &[1]);
    let (x, y) = snap::project(a.scene.camera(), [2.0, 0.0, 0.5]).unwrap();
    a.click(x, y);
    assert_eq!(a.prompt(), "Command:", "{}", said(&a));
    // The top 4 x 5 and 2 of the 3 of the walls, 18 around.
    assert!((mesh_area(&a) - 56.0).abs() < 1e-9, "{}", mesh_area(&a));
    typed(&mut a, "Undo\n");
    cut(&mut a, &[1]);
    let (x, y) = snap::project(a.scene.camera(), [2.0, 0.0, 2.5]).unwrap();
    a.click(x, y);
    assert!((mesh_area(&a) - 38.0).abs() < 1e-9, "{}", mesh_area(&a));
    // From the top both parts are under the cursor: the upper one is in front.
    typed(&mut a, "Undo\n");
    cut(&mut a, &[1]);
    view(&mut a, "Top");
    let (x, y) = snap::project(a.scene.camera(), [2.0, 2.0, 3.0]).unwrap();
    a.click(x, y);
    assert!((mesh_area(&a) - 38.0).abs() < 1e-9, "{}", mesh_area(&a));
}

/// Several cutters: one part goes, the rest stays one mesh.
#[test]
fn mesh_trim_by_a_mesh_and_a_line_together() {
    let mut a = plane_and_line();
    typed(
        &mut a,
        "MeshBox\nXCount=1\nYCount=1\nZCount=1\n1.5,-1,-1\n9,9,-1\n2\n",
    );
    let before = steps(&a);
    cut(&mut a, &[1, 2]);
    typed(&mut a, "0.5,0.5,0\n");
    // Without 1.5 x 1.5.
    assert!((mesh_area(&a) - 9.75).abs() < 1e-9, "{}", said(&a));
    assert!(!said(&a).contains("approx"), "{}", said(&a));
    assert_eq!((a.scene.doc.objects.len(), steps(&a)), (3, before + 1));
}

/// A flat surface cuts exactly, in a perspective view too; a curved curve needs a parallel
/// view (lines and polylines cut along the CPlane Z in any view).
#[test]
fn mesh_trim_by_a_surface_in_a_perspective_view() {
    let mut a = plane_and_line();
    // Through x = 1 at y = 0 and x = 2.5 at y = 3, leaning over in z.
    let corners = [
        [0.3, -1., -1.],
        [0.7, -1., 1.],
        [2.8, 4., -1.],
        [3.2, 4., 1.],
    ];
    let knots = [0., 1.];
    let s = hd::build::nurbs_surface(false, [2, 2], [2, 2], &corners.concat(), &knots, &knots);
    let authority = a.history.authority.as_mut().unwrap();
    let layer = authority.layer().unwrap();
    let object = authority.doc.new_object(s.unwrap(), layer).unwrap();
    authority.step("Add", |t| t.add_object(object)).unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    typed(&mut a, "Circle\n1.5,1.5,7\n1\n");
    a.scene.camera_mut().parallel = false;
    let before = steps(&a);
    cut(&mut a, &[3]);
    assert!(said(&a).contains("perspective"), "{}", said(&a));
    // It asks for other cutters.
    assert!(a.prompt().starts_with("Select cutting objects."));
    assert_eq!(steps(&a), before);
    a.scene.selected = vec![2];
    typed(&mut a, "\n");
    typed(&mut a, "0.5,0.5,0\n");
    assert!((mesh_area(&a) - 6.75).abs() < 1e-9, "{}", said(&a));
    assert!(!said(&a).contains("approx"), "{}", said(&a));
}

/// A curved cut is named approximate with its distance.
#[test]
fn mesh_trim_by_a_circle_is_named_approximate() {
    let mut a = plane_and_line();
    typed(&mut a, "Circle\n1.9,1.6,20\n1.2\n");
    cut(&mut a, &[2]);
    typed(&mut a, "1.9,1.6,0\n");
    let text = said(&a);
    assert!(
        text.contains("cuts along chords (route approx, within "),
        "{text}"
    );
    let off: f64 = (text.rsplit("within ").next().unwrap().split(' ').next())
        .unwrap()
        .parse()
        .unwrap();
    assert!(off > 1e-6 && off <= a.model_tolerance(), "{off}");
    let hole = 12.0 - mesh_area(&a);
    let disc = std::f64::consts::PI * 1.44;
    assert!(hole < disc && disc - hole < 7.6 * off, "{hole} {disc}");
}

/// DeleteInput=Yes deletes the cutters in the same step; Undo brings all back.
#[test]
fn mesh_trim_delete_input_deletes_the_cutters() {
    let mut a = plane_and_line();
    let before = steps(&a);
    cut(&mut a, &[1]);
    typed(&mut a, "DeleteInput=Yes\n");
    assert_eq!(a.prompt(), "Pick the part to delete ( DeleteInput=Yes ):");
    typed(&mut a, "1,0.5,0\n");
    assert!(
        said(&a).ends_with("and deleted 1 cutting object(s)"),
        "{}",
        said(&a)
    );
    assert_eq!((a.scene.doc.objects.len(), steps(&a)), (1, before + 1));
    assert!((mesh_area(&a) - 6.0).abs() < 1e-9);
    typed(&mut a, "Undo\n");
    assert_eq!((a.scene.doc.objects.len(), steps(&a)), (2, before));
    assert_eq!(mesh_area(&a), 12.0);
}

/// A point off the mesh or on the cut names no part and is asked for again; Esc then leaves
/// all as it was.
#[test]
fn mesh_trim_asks_again_and_esc_changes_nothing() {
    let mut a = plane_and_line();
    let was = mesh(&a);
    let before = steps(&a);
    cut(&mut a, &[1]);
    typed(&mut a, "1,0.5,3\n");
    assert!(
        said(&a).ends_with("that point is not on the mesh"),
        "{}",
        said(&a)
    );
    typed(&mut a, "1,1.5,0\n");
    assert!(said(&a).contains("that point is on the cut; pick inside a part"));
    assert_eq!(a.prompt(), "Pick the part to delete ( DeleteInput=No ):");
    a.key(crate::app::Key::Esc, 0, "");
    assert_eq!(a.prompt(), "Command:");
    assert_eq!((mesh(&a), steps(&a)), (was, before));
}

/// One mesh at a time, and only meshes: a curve is refused by name.
#[test]
fn mesh_trim_takes_one_mesh() {
    let mut a = plane_and_line();
    typed(
        &mut a,
        "MeshBox\nXCount=1\nYCount=1\nZCount=1\n9,9,0\n10,10,0\n1\n",
    );
    a.scene.selected = vec![0, 2];
    typed(&mut a, "MeshTrim\n");
    assert!(
        said(&a).ends_with("MeshTrim: select one mesh"),
        "{}",
        said(&a)
    );
    a.scene.selected = vec![1];
    typed(&mut a, "\n");
    assert!(said(&a).contains("is not a mesh; mesh commands take meshes"));
    assert_eq!(a.prompt(), "Select mesh to trim ( DeleteInput=No ):");
}

/// The name of the mesh stays, and so does the layer.
#[test]
fn mesh_trim_keeps_the_name_and_layer() {
    let mut a = plane_and_line();
    let id = mesh(&a).0;
    let h = a.history.authority.as_mut().unwrap();
    let settings = h.doc.layers()[0].clone();
    let mut t = h.doc.begin("Layer");
    let layer = t.add_layer_path("Other", &settings).unwrap();
    assert!(t.commit());
    let mut o = h.doc.object(id).unwrap().clone();
    o.attributes.name = "Sheet".into();
    o.attributes.layer = layer;
    h.step("Name", |t| t.replace_object(o)).unwrap();
    a.history.refresh(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    cut(&mut a, &[1]);
    typed(&mut a, "1,2.5,0\n");
    assert!(
        said(&a).ends_with("MeshTrim: trimmed 'Sheet'"),
        "{}",
        said(&a)
    );
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let at = &doc.object(id).unwrap().attributes;
    assert_eq!((at.name.as_str(), at.layer), ("Sheet", layer));
}

/// A mesh with n-gons is refused by name before anything is cut.
#[test]
fn mesh_trim_refuses_a_mesh_with_ngons() {
    let mut a = app();
    a.ensure_authority().unwrap();
    let v = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
    let square = hd::build::mesh(&v, &[[0, 1, 2, 2], [0, 2, 3, 3]]).unwrap();
    let square = hd::testing::mesh_with_normals(&square, &[0, 1, 2, 3], &[0, 1]).unwrap();
    let authority = a.history.authority.as_mut().unwrap();
    let layer = authority.layer().unwrap();
    let object = authority.doc.new_object(square, layer).unwrap();
    authority.step("Add", |t| t.add_object(object)).unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    a.scene.selected = vec![0];
    typed(&mut a, "MeshTrim\n");
    assert!(
        said(&a).ends_with("has n-gons; trimming those is not implemented yet"),
        "{}",
        said(&a)
    );
    assert_eq!(a.prompt(), "Select mesh to trim ( DeleteInput=No ):");
}
