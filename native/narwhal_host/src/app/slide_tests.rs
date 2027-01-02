// SPDX-License-Identifier: GPL-3.0-or-later
//! Slide, typed and clicked as a user does.
use crate::app::meshcmds::drawn;
use crate::app::tests::{app, typed};
use crate::app::App;
use crate::document::Geometry;
use narwhal_host_document as hd;
use narwhal_host_select::PartKind;
use narwhal_pure_core::mesh_edit::Face;

type P3 = [f64; 3];
const X: &str = "0,0,0\n1,0,0\n";

fn add(a: &mut App, v: &[P3], f: &[Face]) -> hd::Id {
    assert!(hd::opennurbs_available(), "needs the openNURBS document");
    a.ensure_authority().unwrap();
    a.history.authority.as_mut().unwrap().pending_archive = Some(hd::build::mesh(v, f).unwrap());
    let g = Geometry::Mesh {
        vertices: v.to_vec(),
        triangles: drawn(f),
    };
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

/// A flat grid of 2 x 2 unit quads from `x0`: vertex `i + 3 j` is at (x0 + i, j, 0).
fn grid(a: &mut App, x0: f64) -> hd::Id {
    let v: Vec<P3> = (0..9)
        .map(|k| [x0 + f64::from(k % 3), f64::from(k / 3), 0.0])
        .collect();
    add(a, &v, &[0u32, 1, 3, 4].map(|k| [k, k + 1, k + 4, k + 3]))
}

fn stored(a: &App, id: hd::Id) -> (Vec<P3>, Vec<Face>) {
    let doc = &a.history.authority.as_ref().unwrap().doc;
    doc.mesh_faces(id).unwrap()
}

fn undos(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn at(a: &App, p: P3) -> (f64, f64) {
    crate::snap::project(a.scene.camera(), p).unwrap()
}

fn click_at(a: &mut App, p: P3) {
    let (x, y) = at(a, p);
    a.click(x, y);
}

/// A grid, `Slide` started with `options` and the vertices at `picks` picked.
fn started(options: &str, picks: &[P3]) -> (App, hd::Id) {
    let mut a = app();
    let id = grid(&mut a, 0.0);
    a.scene.selected.clear();
    typed(&mut a, &format!("Slide\n{options}"));
    for p in picks {
        click_at(&mut a, *p);
    }
    (a, id)
}

/// Only the vertices in `moved` are elsewhere, in ONE Undo step that brings them back.
fn only(a: &mut App, id: hd::Id, steps: usize, moved: &[(usize, P3)]) {
    let (v, f) = stored(a, id);
    let mut want: Vec<P3> = (0..9)
        .map(|k| [f64::from(k % 3), f64::from(k / 3), 0.0])
        .collect();
    let before = want.clone();
    for (k, p) in moved {
        want[*k] = *p;
    }
    assert_eq!(v, want);
    assert_eq!(undos(a), steps + 1);
    assert!(a.crv_tool.is_none());
    let drawn = a.scene.doc.objects.iter().find(|o| o.id == id.0).unwrap();
    let Geometry::Mesh { vertices, .. } = &drawn.geometry else {
        panic!("a mesh is drawn")
    };
    assert_eq!(*vertices, want);
    typed(a, "Undo\n");
    assert_eq!(stored(a, id), (before, f));
}

#[test]
fn a_vertex_slid_half_an_edge_ends_at_its_midpoint() {
    let (mut a, id) = started("", &[[1.0, 1.0, 0.0]]);
    assert!(last(&a).contains("1 vertex picked"), "{}", last(&a));
    let steps = undos(&a);
    typed(&mut a, "\n");
    assert_eq!(
        a.prompt(),
        "Point to slide from, or type the distance ( Percent=No ):"
    );
    typed(&mut a, "0.5\n");
    assert_eq!(
        a.prompt(),
        "Point to slide from, for a distance of 0.5 ( Percent=No ):"
    );
    typed(&mut a, "0,0,0\n7,1,0\n");
    assert_eq!(
        last(&a),
        format!("Slide: moved 1 vertex of '{}'", a.label_of(id))
    );
    only(&mut a, id, steps, &[(4, [1.5, 1.0, 0.0])]);
}

#[test]
fn two_points_alone_give_the_distance() {
    let (mut a, id) = started("", &[[1.0, 1.0, 0.0]]);
    let steps = undos(&a);
    typed(&mut a, "\n3,3,0\n3,3.25,0\n");
    only(&mut a, id, steps, &[(4, [1.0, 1.25, 0.0])]);
}

#[test]
fn a_distance_longer_than_the_edge_stops_at_the_far_vertex_and_says_so() {
    let (mut a, id) = started("", &[[1.0, 1.0, 0.0]]);
    let steps = undos(&a);
    typed(&mut a, &format!("\n5\n{X}"));
    assert_eq!(
        last(&a),
        format!(
            "Slide: moved 1 vertex of '{}'; 1 vertex stopped at the far end of a shorter edge",
            a.label_of(id)
        )
    );
    only(&mut a, id, steps, &[(4, [2.0, 1.0, 0.0])]);
}

#[test]
fn percent_is_a_share_of_each_edge_and_needs_its_number() {
    let (mut a, id) = started("", &[[1.0, 1.0, 0.0]]);
    let steps = undos(&a);
    typed(&mut a, "\nPercent=Yes\n0,0,0\n1,0,0\n");
    assert_eq!(last(&a), "Slide: type the percentage first");
    typed(&mut a, "101\n");
    assert!(last(&a).contains("at most 100"), "{}", last(&a));
    typed(&mut a, "25\n");
    assert_eq!(
        a.prompt(),
        "Point to slide towards, for 25 percent of each edge ( Percent=Yes ):"
    );
    typed(&mut a, "3,0,0\n");
    only(&mut a, id, steps, &[(4, [1.25, 1.0, 0.0])]);
}

#[test]
fn a_number_is_forgotten_when_percent_changes_its_meaning() {
    let (mut a, _) = started("", &[[1.0, 1.0, 0.0]]);
    typed(&mut a, "\n25\nPercent=No\n");
    assert!(a.prompt().contains("distance of 25"), "{}", a.prompt());
    typed(&mut a, "Percent\n");
    assert!(a.prompt().contains("type the percentage"), "{}", a.prompt());
}

#[test]
fn a_picked_edge_slides_with_both_ends() {
    let (mut a, id) = started("Select=Edges\n", &[[1.0, 0.5, 0.0]]);
    assert!(last(&a).contains("1 edge picked"), "{}", last(&a));
    let steps = undos(&a);
    typed(&mut a, &format!("\n0.25\n{X}"));
    assert_eq!(
        last(&a),
        format!("Slide: moved 2 vertices of '{}'", a.label_of(id))
    );
    let moved = [(1, [1.25, 0.0, 0.0]), (4, [1.25, 1.0, 0.0])];
    only(&mut a, id, steps, &moved);
}

#[test]
fn a_second_click_drops_a_pick_and_a_vertex_without_a_way_stays() {
    let middle = [1.0, 1.0, 0.0];
    let (mut a, id) = started("", &[middle, [2.0, 1.0, 0.0], [0.0, 1.0, 0.0], middle]);
    assert!(last(&a).contains("2 vertices picked"), "{}", last(&a));
    let steps = undos(&a);
    typed(&mut a, &format!("\n0.5\n{X}"));
    assert_eq!(
        last(&a),
        format!(
            "Slide: moved 1 vertex of '{}'; 1 vertex stayed, without an edge that way",
            a.label_of(id)
        )
    );
    only(&mut a, id, steps, &[(3, [0.5, 1.0, 0.0])]);
    // Nothing at all to move: no Undo step.
    let (mut a, id) = started("", &[[2.0, 1.0, 0.0]]);
    let steps = undos(&a);
    typed(&mut a, &format!("\n0.5\n{X}"));
    assert!(
        last(&a).contains(&format!("nothing of '{}' moved", a.label_of(id))),
        "{}",
        last(&a)
    );
    assert_eq!(undos(&a), steps);
}

#[test]
fn vertices_of_two_meshes_slide_in_one_undo_step() {
    let mut a = app();
    let ids = [grid(&mut a, 0.0), grid(&mut a, 4.0)];
    a.scene.selected.clear();
    let (before, steps) = (ids.map(|id| stored(&a, id)), undos(&a));
    typed(&mut a, "Slide\n");
    click_at(&mut a, [1.0, 1.0, 0.0]);
    click_at(&mut a, [5.0, 1.0, 0.0]);
    typed(&mut a, &format!("\n0.5\n{X}"));
    assert_eq!(stored(&a, ids[0]).0[4], [1.5, 1.0, 0.0]);
    assert_eq!(stored(&a, ids[1]).0[4], [5.5, 1.0, 0.0]);
    assert_eq!(undos(&a), steps + 1);
    typed(&mut a, "Undo\n");
    assert_eq!(ids.map(|id| stored(&a, id)), before);
}

#[test]
fn vertices_picked_before_the_command_are_taken_and_other_parts_refused_by_name() {
    let mut a = app();
    let id = grid(&mut a, 0.0);
    a.scene.selected.clear();
    let steps = undos(&a);
    a.sel_parts = vec![(u128::from_le_bytes(id.0), PartKind::Vertex, 4)];
    typed(&mut a, &format!("Slide\n0.5\n{X}"));
    only(&mut a, id, steps, &[(4, [1.5, 1.0, 0.0])]);

    typed(&mut a, "Rectangle\n5,5,0\n8,8,0\n");
    let other = a.scene.doc.objects.last().unwrap();
    let (key, name) = (other.id, a.label_of(hd::Id(other.id)));
    a.scene.selected.clear();
    let steps = undos(&a);
    a.sel_parts = vec![
        (u128::from_le_bytes(id.0), PartKind::Vertex, 4),
        (u128::from_le_bytes(key), PartKind::Edge, 0),
    ];
    typed(&mut a, "Slide\n");
    let want = format!("Slide: '{name}' is not a mesh; nothing changed");
    assert_eq!(last(&a), want);
    assert!(a.crv_tool.is_none());
    assert_eq!(undos(&a), steps);
    // Clicked at the prompt.
    a.sel_parts.clear();
    typed(&mut a, "Slide\n");
    click_at(&mut a, [6.5, 5.0, 0.0]);
    assert_eq!(last(&a), format!("Slide: '{name}' is not a mesh"));
    assert!(a.crv_tool.is_some(), "the command goes on");
}

#[test]
fn a_press_that_is_dragged_gives_both_points() {
    let (mut a, id) = started("", &[[1.0, 1.0, 0.0]]);
    let steps = undos(&a);
    typed(&mut a, "\n0.5\n");
    let (x, y) = at(&a, [1.0, 1.0, 0.0]);
    let (x1, y1) = at(&a, [3.0, 1.2, 0.0]);
    a.press_with(x, y, false, false);
    a.cursor = Some((x1, y1));
    let moved = a.curve_tool_wires(None);
    let shown = |p: P3| moved.iter().flatten().any(|q| *q == p);
    assert!(shown([1.5, 1.0, 0.0]), "the preview has the vertex there");
    a.release(x1, y1);
    only(&mut a, id, steps, &[(4, [1.5, 1.0, 0.0])]);
    // Let go in the same spot it was a click: the second point is still to come.
    let (mut a, _) = started("", &[[1.0, 1.0, 0.0]]);
    typed(&mut a, "\n0.5\n");
    a.press_with(x, y, false, false);
    a.release(x + 1.0, y);
    assert!(a.prompt().starts_with("Point to slide towards"));
}

#[test]
fn wrong_answers_are_named_and_change_nothing() {
    let (mut a, id) = started("", &[]);
    let (before, steps) = (stored(&a, id), undos(&a));
    assert_eq!(
        a.prompt(),
        "Select mesh vertices to slide. Press Enter when done ( Select=Vertices  Percent=No ):"
    );
    click_at(&mut a, [5.0, 5.0, 0.0]);
    assert_eq!(last(&a), "Slide: there is no mesh vertex under the cursor");
    typed(&mut a, "Select=Faces\n");
    assert_eq!(last(&a), "Slide: Select must be Vertices or Edges");
    click_at(&mut a, [1.0, 1.0, 0.0]);
    typed(&mut a, "0.5\n");
    assert!(last(&a).contains("press Enter after the last pick"));
    typed(&mut a, "\n0\n");
    assert_eq!(last(&a), "Slide: the distance must be a number above 0");
    typed(&mut a, "1,1,0\n1,1,0\n");
    assert_eq!(last(&a), "Slide: the two points are at the same place");
    typed(&mut a, "\n");
    assert!(last(&a).contains("click or type a point"));
    assert_eq!((stored(&a, id), undos(&a)), (before, steps));
    assert!(a.crv_tool.is_some());
}

/// An unwelded mesh does not tear open, and the normals follow the new shape.
#[test]
fn vertices_at_one_place_move_together() {
    let mut a = app();
    let v = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [2.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
    ];
    let id = add(&mut a, &v, &[[0, 1, 2, 3], [4, 5, 6, 7]]);
    a.scene.selected.clear();
    typed(&mut a, "Slide\n");
    click_at(&mut a, [1.0, 1.0, 0.0]);
    typed(&mut a, &format!("\n0.5\n{X}"));
    let (v, _) = stored(&a, id);
    assert_eq!((v[2], v[7]), ([1.5, 1.0, 0.0], [1.5, 1.0, 0.0]));
    assert_eq!((v[1], v[4]), ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]));
}

#[test]
fn it_has_a_help_line_and_an_enabled_menu_row() {
    use narwhal_host_chrome::content::MenuRow;
    fn row(rows: &[MenuRow]) -> Option<bool> {
        rows.iter().find_map(|r| match r {
            MenuRow::Item {
                command: Some(c),
                enabled,
                ..
            } if c == "slide" => Some(*enabled),
            MenuRow::Submenu { rows, .. } => row(rows),
            _ => None,
        })
    }
    assert!(crate::help_lines::help_line("Slide").is_some());
    let mut a = app();
    a.width = 1280;
    a.enable_chrome().unwrap();
    a.resize(1280, 800);
    let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
    let mesh = &menus.iter().find(|(n, _)| n == "Mesh").unwrap().1;
    assert_eq!(row(mesh), Some(true));
    a.run_chrome_command("slide");
    assert!(a.prompt().starts_with("Select mesh vertices to slide."));
}
