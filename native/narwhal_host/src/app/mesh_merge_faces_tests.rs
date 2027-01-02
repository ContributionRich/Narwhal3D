// SPDX-License-Identifier: GPL-3.0-or-later
//! MergeFaces (#1790), typed and clicked as a user does.
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::document::Geometry;
use crate::snap;
use narwhal_host_chrome::content::MenuRow;
use narwhal_host_document as hd;
use narwhal_pure_core::mesh_edit::Face;
use narwhal_pure_core::mesh_extract::{face_area, is_open};

const PLANE: &str = "MeshPlane\nXCount=4\nYCount=4\n0,0,0\n4,4,0\n";

fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}

fn steps(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

/// The stored vertices and faces of object `k`, which are also what is drawn.
fn mesh(a: &App, k: usize) -> (hd::Id, Vec<[f64; 3]>, Vec<Face>) {
    let o = &a.scene.doc.objects[k];
    let id = hd::Id(o.id);
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let (v, f) = doc.mesh_faces(id).unwrap();
    let Geometry::Mesh {
        vertices,
        triangles,
    } = &o.geometry
    else {
        panic!("not a mesh");
    };
    assert_eq!(vertices, &v);
    assert_eq!(triangles, &crate::app::meshcmds::drawn(&f));
    (id, v, f)
}

fn area(a: &App, k: usize) -> f64 {
    let (_, v, f) = mesh(a, k);
    f.iter().map(|f| face_area(&v, f)).sum()
}

fn top(a: &mut App) {
    a.scene.active = (a.scene.views.iter().position(|v| v.name == "Top")).unwrap();
    a.scene.camera_mut().parallel = true;
}

fn click_at(a: &mut App, p: [f64; 3]) {
    let (x, y) = snap::project(a.scene.camera(), p).unwrap();
    a.click(x, y);
}

/// The issue's first test: a selected 4 x 4 plane becomes one face of the same area, the
/// same object, in one step that Undo takes back.
#[test]
fn merge_faces_of_a_flat_grid() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    typed(&mut a, PLANE);
    let was = mesh(&a, 0);
    assert_eq!(was.2.len(), 16);
    let before = steps(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "MergeFaces\n");
    assert_eq!(a.prompt(), "Command:");
    assert!(
        said(&a).contains("MergeFaces: merged 16 faces of '")
            && said(&a).ends_with("' into 1 (1 flat region)"),
        "{}",
        said(&a)
    );
    let now = mesh(&a, 0);
    assert_eq!((now.0, now.1.len(), now.2.len()), (was.0, 4, 1));
    assert_eq!((area(&a, 0), steps(&a)), (16.0, before + 1));
    typed(&mut a, "Undo\n");
    assert_eq!(mesh(&a, 0), was);
    typed(&mut a, "Redo\n");
    assert_eq!(mesh(&a, 0), now);
}

/// The issue's second test: a curved mesh says that nothing merges and records no step. The
/// sphere is stored as triangles, whose pairs are flat: those become quads first.
#[test]
fn merge_faces_of_a_curved_mesh_changes_nothing() {
    let mut a = app();
    typed(
        &mut a,
        "MeshSphere\nVerticalFaces=8\nAroundFaces=8\n0,0,0\n2\n",
    );
    a.scene.selected = vec![0];
    typed(&mut a, "MergeFaces\n");
    // Six rings of eight trapezoids, and eight triangles at each pole.
    let was = mesh(&a, 0);
    assert_eq!(was.2.len(), 48 + 16, "{}", said(&a));
    let before = steps(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "MergeFaces\n");
    let line = said(&a).lines().last().unwrap().to_string();
    assert!(
        line.starts_with("MergeFaces: nothing to merge in '"),
        "{line}"
    );
    assert_eq!((mesh(&a, 0), steps(&a)), (was, before));
    assert_eq!(a.prompt(), "Command:");
}

/// A box and a plane in one run and one step; the box stays closed.
#[test]
fn merge_faces_of_two_meshes_is_one_step() {
    let mut a = app();
    typed(
        &mut a,
        "MeshBox\nXCount=2\nYCount=2\nZCount=2\n0,0,0\n4,5,0\n3\n",
    );
    typed(&mut a, "MeshPlane\nXCount=4\nYCount=4\n9,9,0\n13,13,0\n");
    let before = steps(&a);
    a.scene.selected = vec![0, 1];
    typed(&mut a, "MergeFaces\n");
    assert_eq!((mesh(&a, 0).2.len(), mesh(&a, 1).2.len()), (6, 1));
    assert_eq!((area(&a, 0), steps(&a)), (94.0, before + 1));
    let (_, v, f) = mesh(&a, 0);
    assert!(!is_open(&v, &f));
}

/// With nothing selected the faces are clicked; a second click drops one, Esc changes
/// nothing.
#[test]
fn merge_faces_of_clicked_faces_only() {
    let mut a = app();
    typed(&mut a, PLANE);
    top(&mut a);
    a.scene.selected.clear();
    let was = mesh(&a, 0);
    let before = steps(&a);
    typed(&mut a, "MergeFaces\n");
    let ask = "Select mesh faces to merge. Press Enter when done:";
    assert_eq!(a.prompt(), ask);
    for x in [0.4, 1.4, 2.4] {
        click_at(&mut a, [x, 0.4, 0.0]);
    }
    assert!(said(&a).ends_with("3 faces picked"), "{}", said(&a));
    a.key(crate::app::Key::Esc, 0, "");
    assert_eq!((mesh(&a, 0), steps(&a)), (was, before));
    typed(&mut a, "MergeFaces\n");
    // The four squares at the origin; the one beside them is clicked twice.
    for [x, y] in [[0.4, 0.4], [1.4, 0.4], [2.4, 0.4], [1.4, 1.4], [0.4, 1.4]] {
        click_at(&mut a, [x, y, 0.0]);
    }
    click_at(&mut a, [2.6, 0.6, 0.0]);
    assert!(said(&a).ends_with("4 faces picked"), "{}", said(&a));
    typed(&mut a, "\n");
    let (_, v, f) = mesh(&a, 0);
    assert_eq!((area(&a, 0), steps(&a)), (16.0, before + 1));
    // (1, 0), (0, 1) and (1, 1) are gone; the six corners left need three faces.
    assert_eq!((f.len(), v.len()), (12 + 3, 25 - 3), "{}", said(&a));
}

/// Anything but a mesh is refused by name, and so is a mesh with n-gons.
#[test]
fn merge_faces_refuses_by_name() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n1,0,0\n");
    a.scene.selected = vec![0];
    typed(&mut a, "MergeFaces\n");
    assert!(
        said(&a).contains("is not a mesh; mesh commands take meshes"),
        "{}",
        said(&a)
    );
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
    let before = steps(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "MergeFaces\n");
    assert!(
        said(&a).contains("has n-gons; merging faces of those is not implemented yet"),
        "{}",
        said(&a)
    );
    assert_eq!(steps(&a), before);
}

/// The row Mesh > Mesh Edit > Merge Faces exists once, is enabled and runs the command.
#[test]
fn merge_faces_is_on_the_mesh_edit_menu() {
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().expect("chrome on").menus();
    let (_, mesh) = menus.iter().find(|(m, _)| m == "Mesh").expect("Mesh");
    let edit = (mesh.iter())
        .find_map(|r| match r {
            MenuRow::Submenu { label, rows, .. } if label == "Mesh Edit" => Some(rows),
            _ => None,
        })
        .expect("Mesh Edit");
    let found: Vec<_> = (edit.iter())
        .filter_map(|r| match r {
            MenuRow::Item {
                label,
                command: Some(c),
                enabled,
            } if c == "mergefaces" => Some((label.as_str(), *enabled)),
            _ => None,
        })
        .collect();
    assert_eq!(found, [("Merge Faces", true)]);
}
