// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::app::tests::{app, four_views, typed};

fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}

fn undos(a: &App) -> usize {
    let h = a.history.authority.as_ref();
    h.map_or(0, |h| h.doc.undo_count())
}

fn last(a: &App) -> hd::Id {
    hd::Id(a.scene.doc.objects.last().unwrap().id)
}

fn put(a: &mut App, g: Geometry) -> hd::Id {
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    last(a)
}

/// A cubic in one piece, `z` up: the bar at its start ends at the second control point.
fn arch(z: f64) -> Geometry {
    Geometry::Curve(NurbsCurve {
        order: 4,
        knots: vec![0., 0., 0., 1., 1., 1.],
        cvs: [[0., 0.], [1., 2.], [4., 2.], [5., 0.]]
            .iter()
            .flat_map(|[x, y]| [*x, *y, z, 1.])
            .collect(),
        rational: false,
    })
}

/// A flat surface in one piece, straight one way: 3 across in x, 2 along y.
fn sheet() -> Geometry {
    Geometry::Brep {
        faces: vec![crate::document::Face {
            surface: crate::document::NurbsSurface {
                order: [3, 2],
                count: [3, 2],
                knots: [vec![0., 0., 1., 1.], vec![0., 1.]],
                cvs: (0..6)
                    .flat_map(|k| [f64::from(k / 2), 4. * f64::from(k % 2), 0., 1.])
                    .collect(),
                rational: false,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }],
        edges: Vec::new(),
    }
}

fn net(a: &App, id: hd::Id) -> Net {
    a.net_of(id, &a.geometry_of(id).unwrap()).unwrap()
}

fn points(n: &Net) -> Vec<P3> {
    n.cvs
        .chunks(4)
        .map(|h| [0, 1, 2].map(|c| h[c] / h[3]))
        .collect()
}

fn near(a: P3, b: P3) {
    assert!(dist(a, b) < 1e-9, "{a:?} {b:?}");
}

fn run(a: &mut App, id: hd::Id, keys: &str) {
    let name = id.to_uuid_string();
    typed(a, &format!("SelNone\nHBar\n{name}\n{keys}"));
}

/// Typed: the place, an end, the other end and the place again; Enter is one Undo step.
#[test]
fn handles_are_typed_and_enter_is_one_undo() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    let id = put(&mut a, arch(0.));
    let (before, n) = (net(&a, id), undos(&a));
    typed(&mut a, "HBar\n");
    assert_eq!(a.prompt(), "Select curve or surface to edit:");
    typed(&mut a, &format!("{}\n", id.to_uuid_string()));
    assert_eq!(a.prompt(), "Point on it for the handlebar:");
    // The nearest place is taken.
    typed(&mut a, "-1,-1,0\n");
    assert_eq!(a.prompt(), "Handle to move. Press Enter when done:");
    typed(&mut a, "1,2,0\n");
    assert_eq!(a.prompt(), "New end of the tangent:");
    typed(&mut a, "2,2,0\n");
    assert!(said(&a).ends_with("HBar: moved the end of the tangent by 1"));
    assert_eq!(
        a.prompt(),
        "Handle to move. Press Enter when done ( Undo ):"
    );
    // The end across, and then the place, which takes the tangent along.
    typed(&mut a, "-2,-2,0\n0,-3,0\n");
    typed(&mut a, "0,0,0\n");
    assert_eq!(a.prompt(), "Point to move the place to ( Undo ):");
    typed(&mut a, "1,0,0\n");
    assert_eq!((net(&a, id), undos(&a)), (before.clone(), n));
    typed(&mut a, "\n");
    assert!(a.crv_tool.is_none());
    assert!(said(&a).ends_with("HBar: the curve changed (3 moves)"));
    let after = net(&a, id);
    let want = [[1., 0., 0.], [1., 3., 0.], [4., 2., 0.], [5., 0., 0.]];
    points(&after)
        .into_iter()
        .zip(want)
        .for_each(|(p, q)| near(p, q));
    assert_eq!((after.order, &after.knots), (before.order, &before.knots));
    assert_eq!((a.scene.doc.objects.len(), undos(&a)), (1, n + 1));
    typed(&mut a, "Undo\n");
    assert_eq!(net(&a, id), before);
    typed(&mut a, "Redo\n");
    assert_eq!(net(&a, id), after);
}

/// `Undo` within the command; no move, a move to the same spot and Esc change nothing.
#[test]
fn moves_are_taken_back() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    let id = put(&mut a, arch(0.));
    let (before, n) = (net(&a, id), undos(&a));
    run(&mut a, id, "0,0,0\n1,2,0\n3,3,0\n3,3,0\n4,4,0\n");
    typed(&mut a, "Undo\n");
    // A held handle is let go.
    typed(&mut a, "0,0,0\nUndo\n");
    assert_eq!(a.prompt(), "Handle to move. Press Enter when done:");
    let bar = a.crv_tool.as_ref().unwrap().hbar.bar.as_ref().unwrap();
    near(bar.handles()[1].1, [1., 2., 0.]);
    typed(&mut a, "0,0,0\n0,0,0\n");
    assert!(said(&a).ends_with("HBar: nothing moved"), "{}", said(&a));
    typed(&mut a, "\n");
    assert!(said(&a).ends_with("HBar: nothing changed"), "{}", said(&a));
    assert!(a.crv_tool.is_none());
    // An end on the place leaves no tangent.
    let name = a.label_of(id);
    run(&mut a, id, "0,0,0\n1,2,0\n0,0,0\n");
    let want = format!("HBar: '{name}' needs a tangent with a length there");
    assert!(said(&a).ends_with(&want), "{}", said(&a));
    typed(&mut a, "1,2,0\n3,3,0\n");
    a.key(crate::app::Key::Esc, 0, "");
    assert!(a.crv_tool.is_none());
    assert_eq!((net(&a, id), undos(&a)), (before, n));
}

/// Both bars of a surface that was chosen before.
#[test]
fn a_surface_has_two_bars() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    let id = put(&mut a, sheet());
    let n = undos(&a);
    a.scene.selected = vec![0];
    typed(&mut a, "HBar\n0,0,0\n");
    let bar = a.crv_tool.as_ref().unwrap().hbar.bar.clone().unwrap();
    let at: Vec<P3> = bar.handles().iter().map(|h| h.1).collect();
    let want = [[0., 0.], [1., 0.], [-1., 0.], [0., 4.], [0., -4.]];
    assert_eq!(at.len(), 5);
    at.iter()
        .zip(want)
        .for_each(|(p, [x, y])| near(*p, [x, y, 0.]));
    typed(&mut a, "1,0,0\n1,0,2\n0,4,0\n0,4,3\n");
    // The bars, a square for each handle, and the surface.
    let w = a.curve_tool_wires(None);
    near(w[0][0], [1., 0., 2.]);
    near(w[1][0], [0., 4., 3.]);
    assert!(w.len() > 7);
    typed(&mut a, "\n");
    assert!(said(&a).ends_with("HBar: the surface changed (2 moves)"));
    let p = points(&net(&a, id));
    near(p[0], [0., 0., 0.]);
    near(p[1], [0., 4., 3.]);
    near(p[2], [1., 0., 2.]);
    assert_eq!(undos(&a), n + 1);
}

/// A circle stays closed, smooth and as it was weighted.
#[test]
fn a_circle_stays_closed_and_smooth() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    typed(&mut a, "Circle\n0,0,0\n4\n");
    let id = last(&a);
    let before = net(&a, id);
    run(&mut a, id, "4,0,0\n4,0,0\n6,1,1\n\n");
    let after = net(&a, id);
    let w = |n: &Net| n.cvs.chunks(4).map(|h| h[3]).collect::<Vec<_>>();
    assert_eq!(w(&after), w(&before));
    let p = points(&after);
    let n = p.len() - 1;
    near(p[0], [6., 1., 1.]);
    near(p[n], p[0]);
    for i in (0..n).step_by(2) {
        let (x, y) = (sub(p[i], p[(i + n - 1) % n]), sub(p[i + 1], p[i]));
        let k = dist(x, [0.; 3]) / dist(y, [0.; 3]);
        near(x, y.map(|c| c * k));
    }
}

/// Dragged in a view: the handle is under the cursor, high above the construction plane;
/// the curve follows before the button is let go, and then it is a move.
#[test]
fn a_handle_is_dragged() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = four_views();
    let id = put(&mut a, arch(3.));
    let before = net(&a, id);
    for k in 0..a.scene.views.len() {
        a.scene.active = k;
        run(&mut a, id, "0,0,3\n");
        let cam = a.scene.views[k].camera;
        let (x, y) = crate::snap::project(&cam, [1., 2., 3.]).unwrap();
        assert_eq!(a.scene.view_at(x, y), Some(k));
        // Beside the handles nothing is taken.
        a.press_with(x + 25., y + 25., false, false);
        assert!(said(&a).ends_with("HBar: no handle there; click one of them"));
        a.release(x + 25., y + 25.);
        a.press_with(x + 2., y, false, false);
        let held = a.crv_tool.as_ref().unwrap().hbar.held;
        assert!(
            matches!(held, Some(Handle::End { along: 0, .. })),
            "{held:?}"
        );
        let (x1, y1) = (x + 30., y + 20.);
        a.cursor(x1, y1);
        let to = a.hbar_target(x1, y1).unwrap();
        let (px, py) = crate::snap::project(&cam, to).unwrap();
        assert!(
            (px - x1).hypot(py - y1) < 1e-3,
            "{k}: {px} {py} for {x1} {y1}"
        );
        // Level with the construction plane, so as high above it as it was.
        let n = cam.cplane[3];
        let rise: f64 = (0..3).map(|c| (to[c] - [1., 2., 3.][c]) * n[c]).sum();
        assert!(rise.abs() < 1e-9, "{k}: {rise} off its plane");
        let w = a.curve_tool_wires(None);
        assert_eq!(w.len(), 1 + 3 + 1);
        let end = w[0]
            .iter()
            .map(|p| dist(*p, to))
            .fold(f64::INFINITY, f64::min);
        assert!(end < 1e-9, "{k}: the bar is {end} off");
        assert_eq!(net(&a, id), before);
        a.release(x1, y1);
        let s = &a.crv_tool.as_ref().unwrap().hbar;
        assert_eq!((s.edits(), s.held), (1, None));
        let ends = s.bar.as_ref().unwrap().handles();
        assert!(ends.iter().any(|h| dist(h.1, to) < 1e-9));
        // A click that stays where it is takes the handle, and the next one puts it.
        let (x, y) = crate::snap::project(&cam, to).unwrap();
        for (x, y) in [(x, y), (x - 20., y + 5.)] {
            a.cursor(x, y);
            a.press_with(x, y, false, false);
            a.release(x, y);
        }
        assert_eq!(a.crv_tool.as_ref().unwrap().hbar.edits(), 2);
        a.key(crate::app::Key::Esc, 0, "");
        assert_eq!(net(&a, id), before);
    }
}

/// DragMode=World in a side view sees its plane from the edge: the handle then goes in the
/// plane of the view, under the cursor.
#[test]
fn a_plane_seen_from_its_edge_gives_way_to_the_view() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = four_views();
    let id = put(&mut a, arch(3.));
    a.drag_plane = crate::app::view_tools::DragPlane::World;
    let mut edges = 0;
    for k in 0..a.scene.views.len() {
        a.scene.active = k;
        let cam = a.scene.views[k].camera;
        if cam.forward()[2].abs() > 1e-9 {
            continue;
        }
        edges += 1;
        run(&mut a, id, "0,0,3\n1,2,3\n");
        let (x, y) = crate::snap::project(&cam, [1., 2., 3.]).unwrap();
        let (x1, y1) = (x + 30., y + 20.);
        let to = a.hbar_target(x1, y1).expect("a place");
        let (px, py) = crate::snap::project(&cam, to).unwrap();
        assert!((px - x1).hypot(py - y1) < 1e-3, "{k}: {px} {py}");
        let f = cam.forward();
        let deep: f64 = (0..3).map(|c| (to[c] - [1., 2., 3.][c]) * f[c]).sum();
        assert!(deep.abs() < 1e-9, "{k}: {deep} deep");
        a.key(crate::app::Key::Esc, 0, "");
    }
    assert_eq!(edges, 2);
}

/// A click takes the place that is seen, not one near the construction plane below it.
#[test]
fn a_click_takes_the_place_that_is_seen() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    let id = put(&mut a, arch(3.));
    run(&mut a, id, "");
    let place = [2.5, 1.5, 3.];
    let cam = *a.view_camera(400., 300.).unwrap();
    let (x, y) = crate::snap::project(&cam, place).unwrap();
    a.curve_tool_click(x, y);
    let bar = a.crv_tool.as_ref().unwrap().hbar.bar.clone().unwrap();
    assert!(dist(bar.handles()[0].1, place) < 1e-5);
}

/// Refused by name, with nothing changed.
#[test]
fn refusals_name_the_object() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    let c = put(&mut a, arch(0.));
    let point = put(&mut a, Geometry::Point([9., 0., 0.]));
    let label = a.label_of(point);
    run(&mut a, point, "");
    let want = format!("HBar: '{label}' is not a curve or a surface");
    assert!(said(&a).ends_with(&want), "{}", said(&a));
    assert_eq!(a.prompt(), "Select curve or surface to edit:");
    a.key(crate::app::Key::Esc, 0, "");
    let name = c.to_uuid_string();
    typed(&mut a, &format!("CageEdit\n{name}\n\nBoundingBox\n\n\n\n"));
    let cage = last(&a);
    assert!(a.cage_binding_of(cage.0).is_some(), "{}", said(&a));
    let n = undos(&a);
    run(&mut a, cage, "");
    assert!(said(&a).contains("is a cage, whose objects would not follow"));
    assert_eq!(undos(&a), n);
}

/// Real trimmed surfaces and solids.
#[cfg(feature = "exact")]
#[test]
fn exact_trims_and_solids_are_refused() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = app();
    typed(&mut a, "Box\n0,0,0\n2,2,0\n2\n");
    let solid = last(&a);
    typed(&mut a, "SelNone\nCircle\n9,0,0\n2\n");
    a.scene.selected = vec![a.scene.doc.objects.len() as u32 - 1];
    typed(&mut a, "PlanarSrf\n");
    let disc = last(&a);
    let n = undos(&a);
    for (id, why) in [
        (
            solid,
            "is a polysurface or a solid, which is not implemented yet",
        ),
        (disc, "is a trimmed surface, which is not implemented yet"),
    ] {
        let want = format!("HBar: '{}' {why}", a.label_of(id));
        run(&mut a, id, "");
        assert!(said(&a).ends_with(&want), "{want}: {}", said(&a));
        a.key(crate::app::Key::Esc, 0, "");
    }
    assert_eq!(undos(&a), n);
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
            } if c == "hbar" => Some(*enabled),
            MenuRow::Submenu { rows, .. } => row(rows),
            _ => None,
        })
    }
    assert!(crate::help_lines::help_line("HBar").is_some());
    assert!(crate::app::HOST_RUN_COMMANDS.contains(&"HBar"));
    let mut a = app();
    a.width = 1280;
    a.enable_chrome().unwrap();
    a.resize(1280, 800);
    let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
    assert_eq!(menus.iter().find_map(|(_, r)| row(r)), Some(true));
    a.run_chrome_command("hbar");
    assert_eq!(a.prompt(), "Select curve or surface to edit:");
}
