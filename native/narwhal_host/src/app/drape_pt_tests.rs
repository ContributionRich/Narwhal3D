//! SPDX-License-Identifier: GPL-3.0-or-later
//! DrapePt (#1771) in the app: the acceptance tests of the issue, exact points on curved
//! faces, what the rays pass, and what is refused.
use super::*;
use crate::app::tests::{app, typed};
use narwhal_host_chrome::content::MenuRow;

const BOX: &str = "MeshBox\nXCount=1\nYCount=1\nZCount=1\n0,0,0\n2,2,0\n3\n";

fn said(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn steps(a: &App) -> usize {
    (a.history.authority.as_ref()).map_or(0, |h| h.doc.undo_count())
}

fn points(a: &App) -> Vec<P3> {
    (a.scene.doc.objects.iter())
        .filter_map(|o| match o.geometry {
            Geometry::Point(p) => Some(p),
            _ => None,
        })
        .collect()
}

fn view(a: &mut App, name: &str) {
    a.scene.active = (a.scene.views.iter().position(|v| v.name == name)).expect(name);
    a.scene.camera_mut().parallel = true;
}

/// The Top view of a document made by `text`.
fn top(text: &str) -> App {
    let mut a = app();
    typed(&mut a, text);
    a.scene.selected.clear();
    view(&mut a, "Top");
    a
}

fn near(a: P3, b: P3, by: f64) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= by)
}

/// A surface of `count` control points, one span each way.
fn add_surface(a: &mut App, count: [i32; 2], cv: &[f64]) {
    let ends = |n: i32| [vec![0.0; n as usize - 1], vec![1.0; n as usize - 1]].concat();
    let (ku, kv) = (ends(count[0]), ends(count[1]));
    let s = hd::build::nurbs_surface(false, count, count, cv, &ku, &kv).unwrap();
    a.ensure_authority().unwrap();
    let h = a.history.authority.as_mut().unwrap();
    let layer = h.layer().unwrap();
    let object = h.doc.new_object(s, layer).unwrap();
    h.step("Add", |t| t.add_object(object)).unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
}

/// The issue's first test: nine points at the top height, its border included, in ONE Undo
/// step.
#[test]
fn a_3x3_grid_over_a_box_top_adds_9_points_at_the_top_height() {
    let mut a = top(BOX);
    let before = steps(&a);
    typed(&mut a, "DrapePt\n");
    let ask = a.curve_tool_prompt().unwrap();
    assert_eq!(
        ask,
        "First corner of point grid ( AutoSpacing=Yes  Spacing=1 ):"
    );
    typed(&mut a, "0,0,0\n");
    let ask = a.curve_tool_prompt().unwrap();
    assert_eq!(ask, "Opposite corner ( AutoSpacing=Yes  Spacing=1 ):");
    typed(&mut a, "2,2,0\n");
    assert_eq!(said(&a), "DrapePt: 9 points added");
    let want: Vec<P3> = (0..9)
        .map(|k| [(k % 3) as f64, (k / 3) as f64, 3.0])
        .collect();
    assert_eq!(points(&a), want);
    assert_eq!(steps(&a), before + 1);
    typed(&mut a, "Undo\n");
    assert_eq!((points(&a).len(), a.scene.doc.objects.len()), (0, 1));
}

/// AutoSpacing=No: U points along the view's right and V along its up, from corner to
/// corner whichever way the second one is, whatever Spacing was.
#[test]
fn the_counts_set_the_grid_without_auto_spacing() {
    let mut a = top(BOX);
    typed(&mut a, "DrapePt\nSpacing=0.1\nAutoSpacing=No\n");
    let ask = a.curve_tool_prompt().unwrap();
    assert_eq!(
        ask,
        "First corner of point grid ( AutoSpacing=No  U=10  V=10 ):"
    );
    typed(&mut a, "U=5\nV=3\n2,0,0\n0,1,0\n");
    assert_eq!(said(&a), "DrapePt: 15 points added");
    let want: Vec<P3> = (0..15)
        .map(|k| [2.0 - 0.5 * (k % 5) as f64, 0.5 * (k / 5) as f64, 3.0])
        .collect();
    assert_eq!(points(&a), want);
    typed(&mut a, "Undo\nDrapePt\nAutoSpacing=No\n0,0,0\n2,2,0\n");
    assert_eq!(points(&a).len(), 100, "{}", said(&a));
}

/// The issue's second test: rays outside every object add no points, and a run with none
/// at all records nothing.
#[test]
fn rays_outside_every_object_add_no_points() {
    let mut a = top(BOX);
    typed(&mut a, "DrapePt\nSpacing=2\n-2,-2,0\n4,4,0\n");
    assert_eq!(points(&a).len(), 4, "{}", said(&a));
    assert_eq!(
        said(&a),
        "DrapePt: 4 points added; 12 of the grid's places are over no object"
    );
    typed(&mut a, "Undo\n");
    let before = steps(&a);
    typed(&mut a, "DrapePt\n5,5,0\n8,8,0\n");
    assert_eq!(said(&a), "DrapePt: no object under the grid; nothing added");
    assert_eq!((points(&a).len(), steps(&a)), (0, before));
}

/// The grid goes along the view's right and up, and the rays along its direction: from the
/// front the box is met at y = 0, wherever the corners lie in depth.
#[test]
fn the_rays_look_along_the_active_view() {
    let mut a = top(BOX);
    view(&mut a, "Front");
    typed(&mut a, "DrapePt\n0,-7,1\n2,9,2.5\n");
    let mut got = points(&a);
    got.sort_by(|p, q| p.partial_cmp(q).unwrap());
    let want: Vec<P3> = (0..6)
        .map(|k| [(k / 2) as f64, 0.0, 1.0 + (k % 2) as f64])
        .collect();
    assert!(got.iter().zip(&want).all(|(p, q)| near(*p, *q, 1e-12)));
    assert_eq!(got.len(), 6, "{got:?}");
}

/// On a curved surface the points are exact, not on its display triangles; of two surfaces
/// the nearer one is met, and a curve above them is none.
#[test]
fn points_lie_exactly_on_a_curved_surface() {
    let mut a = top("Line\n-1,1,9\n9,1,9\n");
    // z = 4 t (1 - t) with x = 4 t, over y = 0 to 2; and a flat one below it, to x = 8.
    let arch = [
        [0., 0., 0.],
        [0., 2., 0.],
        [2., 0., 2.],
        [2., 2., 2.],
        [4., 0., 0.],
        [4., 2., 0.],
    ];
    let flat = [[0., 0., -1.], [0., 2., -1.], [8., 0., -1.], [8., 2., -1.]];
    add_surface(&mut a, [2, 2], &flat.concat());
    add_surface(&mut a, [3, 2], &arch.concat());
    typed(&mut a, "DrapePt\nSpacing=0.7\n0.35,0.5,0\n6,1.5,0\n");
    let got = points(&a);
    assert_eq!(got.len(), 18, "{}", said(&a));
    for (k, p) in got.iter().enumerate() {
        let x = 0.35 + 0.7 * (k % 9) as f64;
        let t = x / 4.0;
        let z = if x < 4.0 { 4.0 * t * (1.0 - t) } else { -1.0 };
        let want = [x, 0.5 + 0.7 * (k / 9) as f64, z];
        assert!(near(*p, want, 1e-12), "{p:?}, not {want:?}");
    }
}

/// Hidden objects, points, curves and hatches do not stop a ray.
#[test]
fn only_visible_surfaces_and_meshes_stop_the_rays() {
    let mut a = top("Circle\n1,1,8\n5\nPoint\n1,1,7\n");
    a.scene.selected = vec![0];
    typed(&mut a, "Hatch\n\n");
    assert_eq!(a.scene.doc.objects.len(), 3, "{}", said(&a));
    typed(&mut a, "DrapePt\n0,0,0\n2,2,0\n");
    assert_eq!(said(&a), "DrapePt: no object under the grid; nothing added");
    typed(&mut a, BOX);
    typed(&mut a, "MeshPlane\nXCount=1\nYCount=1\n0,0,5\n2,2,5\n");
    let plane = a.scene.doc.objects.len() as u32 - 1;
    a.scene.selected = vec![plane];
    typed(&mut a, "Hide\n");
    view(&mut a, "Top");
    typed(&mut a, "DrapePt\n0,0,0\n2,2,0\n");
    let got = points(&a);
    assert_eq!(got.len(), 10, "{}", said(&a));
    assert_eq!(got.iter().filter(|p| p[2] == 3.0).count(), 9, "{got:?}");
}

/// A mesh inside a block stops the rays where the block stands.
#[test]
fn a_block_is_draped_where_it_stands() {
    let mut a = top(BOX);
    let member = hd::Id(a.scene.doc.objects[0].id);
    let h = a.history.authority.as_mut().unwrap();
    h.step("Block", |t| {
        t.create_block("B", [-10.0, 0.0, 0.0], &[member])
    })
    .unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    let Geometry::Instance(parts) = &a.scene.doc.objects[0].geometry else {
        panic!("no block");
    };
    let Geometry::Mesh { vertices, .. } = &parts[0].0 else {
        panic!("no mesh");
    };
    let x = vertices.iter().map(|v| v[0]).fold(f64::INFINITY, f64::min);
    typed(&mut a, &format!("DrapePt\n{x},0,0\n{},2,0\n", x + 2.0));
    let got = points(&a);
    assert_eq!(got.len(), 9, "{}", said(&a));
    assert!(got.iter().all(|p| p[2] == 3.0), "{got:?}");
}

#[test]
fn what_cannot_be_done_is_said_and_asked_again() {
    let mut a = top(BOX);
    let before = steps(&a);
    a.scene.camera_mut().parallel = false;
    typed(&mut a, "DrapePt\n0,0,0\n2,2,0\n");
    let perspective = "DrapePt in a perspective view is not implemented yet; use a parallel view";
    assert_eq!(said(&a), perspective);
    a.scene.camera_mut().parallel = true;
    typed(&mut a, "0,2,0\n");
    let flat = "DrapePt: the rectangle has no area; nothing added";
    assert_eq!(said(&a), flat);
    for bad in ["Spacing=0", "Spacing=-1", "Spacing=a", "-3"] {
        typed(&mut a, &format!("{bad}\n"));
        assert_eq!(said(&a), "Spacing needs a number above 0, as Spacing=2");
    }
    typed(&mut a, "Spacing=0.01\n2,2,0\n");
    let many = "DrapePt: more than 10000 points; use a wider Spacing";
    assert_eq!(said(&a), many);
    typed(&mut a, "what\n");
    assert_eq!(said(&a), "Unknown answer \"what\"");
    assert_eq!((points(&a).len(), steps(&a)), (0, before));
    for (bad, say) in [
        ("v=5", "U and V are for AutoSpacing=No"),
        ("AutoSpacing=7", "AutoSpacing is Yes or No"),
        ("AutoSpacing=No\nU=1", "U is a whole number from 2 to 10000"),
        ("V=-2", "V is a whole number from 2 to 10000"),
        ("Spacing=2", "Spacing is for AutoSpacing=Yes"),
        ("7", "Type the counts as U=10 and V=10"),
        (
            "U=101\nV=100\n2,2,0",
            "DrapePt: more than 10000 points; use smaller U and V",
        ),
    ] {
        typed(&mut a, &format!("{bad}\n"));
        assert_eq!(said(&a), say, "{bad}");
    }
    assert_eq!((points(&a).len(), steps(&a)), (0, before));
    // The first corner still stands; a number alone is the spacing.
    typed(&mut a, "AutoSpacing\n2\n2,2,0\n");
    assert_eq!(points(&a).len(), 4, "{}", said(&a));
    // Esc and Enter leave the document as it is.
    typed(&mut a, "DrapePt\n0,0,0\n\u{1b}");
    typed(&mut a, "DrapePt\n0,0,0\n\n");
    assert!(a.crv_tool.is_none());
    assert_eq!((points(&a).len(), steps(&a)), (4, before + 1));
}

/// The rectangle is drawn square to the view while the second corner is chosen.
#[test]
fn the_rectangle_is_drawn_square_to_the_view() {
    let mut a = top("");
    view(&mut a, "Front");
    typed(&mut a, "DrapePt\n1,4,1\n");
    assert!(a.curve_tool_wires(None).is_empty());
    let w = a.curve_tool_wires(Some([3.0, 9.0, 2.0]));
    let want = [[1., 4., 1.], [3., 4., 1.], [3., 4., 2.], [1., 4., 2.]];
    assert_eq!((w.len(), w[0].len()), (1, 5));
    assert!((0..5).all(|k| near(w[0][k], want[k % 4], 1e-12)), "{w:?}");
}

/// Exact solids (exact kernel): a box with a round hole through it, and a sphere.
#[test]
fn exact_solids_are_met_on_their_exact_faces() {
    if !cfg!(feature = "exact") {
        return;
    }
    let mut a = top("Box\n0,0,0\n4,4,0\n2\nCylinder\n2,2,-1\n0.9\n4\n");
    let [plate, hole] = [0, 1].map(|k| a.scene.doc.objects[k].id_string());
    typed(&mut a, &format!("BooleanDifference\n{plate}\n\n{hole}\n\n"));
    typed(&mut a, &format!("Delete\n{hole}\n\n"));
    assert_eq!(a.scene.doc.objects.len(), 1, "{}", said(&a));
    typed(&mut a, "Sphere\n8,2,0\n1.5\n");
    a.scene.selected.clear();
    view(&mut a, "Top");
    typed(&mut a, "DrapePt\n0,0,0\n4,4,0\n");
    let got = points(&a);
    assert_eq!(got.len(), 24, "all but the hole's middle: {}", said(&a));
    assert!(got.iter().all(|p| (p[2] - 2.0).abs() < 1e-12), "{got:?}");
    typed(&mut a, "Undo\nDrapePt\n0.5\n7,1,0\n9,3,0\n");
    let got = points(&a);
    assert_eq!(got.len(), 25, "{}", said(&a));
    for [x, y, z] in got {
        let want = (2.25 - (x - 8.0).powi(2) - (y - 2.0).powi(2)).sqrt();
        assert!((z - want).abs() < 1e-10, "{x} {y} {z}, not {want}");
    }
}

/// A block with an exact solid in it is refused by name under the rectangle, and does not
/// matter elsewhere (exact kernel).
#[test]
fn a_solid_in_a_block_is_refused_by_name() {
    if !cfg!(feature = "exact") {
        return;
    }
    let mut a = top("Box\n0,0,0\n2,2,0\n3\n");
    let member = hd::Id(a.scene.doc.objects[0].id);
    let h = a.history.authority.as_mut().unwrap();
    h.step("Block", |t| t.create_block("B", [0.0; 3], &[member]))
        .unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    let before = steps(&a);
    typed(&mut a, "DrapePt\n0,0,0\n2,2,0\n");
    assert!(said(&a).contains("is a block with a solid in it, which is not implemented yet"));
    assert_eq!((points(&a).len(), steps(&a)), (0, before));
    typed(&mut a, "MeshPlane\nXCount=1\nYCount=1\n6,0,5\n8,2,5\n");
    view(&mut a, "Top");
    typed(&mut a, "DrapePt\n6,0,0\n8,2,0\n");
    assert_eq!(points(&a).len(), 9, "{}", said(&a));
}

/// A locked object is visible, so it stops the rays.
#[test]
fn a_locked_object_is_draped_too() {
    let mut a = top(BOX);
    a.scene.selected = vec![0];
    typed(&mut a, "Lock\n");
    assert_eq!(a.scene.doc.locked.len(), 1, "{}", said(&a));
    typed(&mut a, "DrapePt\n0,0,0\n2,2,0\n");
    assert_eq!(points(&a).len(), 9, "{}", said(&a));
}

/// A solid that the document holds as triangles only is refused by name, not draped on
/// those triangles (exact kernel).
#[test]
fn a_solid_held_as_triangles_is_refused_by_name() {
    if !cfg!(feature = "exact") {
        return;
    }
    let mut a = top("Sphere\n0,0,0\n2\n");
    let id = hd::Id(a.scene.doc.objects[0].id);
    let h = a.history.authority.as_mut().unwrap();
    let object = h.doc.object(id).unwrap();
    let master = hd::Master::measure(object.master.as_ref().unwrap().bintools.clone()).unwrap();
    let layer = object.attributes.layer;
    let o = hd::testing::object_from_master_triangulated(&h.doc, master, layer, None).unwrap();
    h.step("Triangles", |t| {
        t.delete_object(id)?;
        t.add_object(o)
    })
    .unwrap();
    a.history.refresh_all(&mut a.scene.doc).unwrap();
    a.scene.rebuild();
    assert!(matches!(
        a.scene.doc.objects[0].geometry,
        Geometry::Solid(_)
    ));
    let before = steps(&a);
    typed(&mut a, "DrapePt\n0,0,0\n1,1,0\n");
    let why = "is a solid without an exact NURBS form, which is not implemented yet";
    assert!(said(&a).contains(why), "{}", said(&a));
    assert_eq!((points(&a).len(), steps(&a)), (0, before));
}

/// The row Curve > Points and Basic Curves > Drape Point Grid exists once and is enabled,
/// and the command has a help line.
#[test]
fn drape_pt_is_on_the_menu_and_has_a_help_line() {
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().expect("chrome on").menus();
    let (_, curve) = menus.iter().find(|(m, _)| m == "Curve").expect("Curve");
    let rows = (curve.iter())
        .find_map(|r| match r {
            MenuRow::Submenu { label, rows, .. } if label == "Points and Basic Curves" => {
                Some(rows)
            }
            _ => None,
        })
        .expect("Points and Basic Curves");
    let found: Vec<_> = (rows.iter())
        .filter_map(|r| match r {
            MenuRow::Item {
                label,
                command: Some(c),
                enabled,
            } if c == "drapept" => Some((label.as_str(), *enabled)),
            _ => None,
        })
        .collect();
    assert_eq!(found, [("Drape Point Grid", true)]);
    let help = crate::help_lines::HELP
        .iter()
        .find(|(n, _)| *n == "DrapePt");
    assert!(help.is_some_and(|(_, line)| line.contains("AutoSpacing")));
}
