//! SPDX-License-Identifier: GPL-3.0-or-later
//! Drape (#1770) in the app: the acceptance tests of the issue, the maximum depth, what is
//! ignored, the measured deviation, and what is refused.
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

/// The surfaces of the document, as it displays them.
fn surfaces(a: &App) -> Vec<NurbsSurface> {
    (a.scene.doc.objects.iter())
        .filter_map(|o| match &o.geometry {
            Geometry::Brep { faces, edges } if faces.len() == 1 && edges.is_empty() => {
                Some(faces[0].surface.clone())
            }
            _ => None,
        })
        .collect()
}

/// The one surface that a run added to a document without any.
fn made(a: &App) -> NurbsSurface {
    let mut all = surfaces(a);
    assert_eq!(all.len(), 1, "{}", said(a));
    all.remove(0)
}

fn at(s: &NurbsSurface, u: f64, v: f64) -> P3 {
    crate::app::dir::surface_frame(s, u, v).unwrap().0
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

fn deviation(a: &App) -> f64 {
    let s = said(a);
    let (_, rest) = s.split_once("measured deviation ").expect("a deviation");
    let word = rest.trim_start_matches("under ").split(' ').next().unwrap();
    word.parse().unwrap()
}

/// The issue's first test: over a box top the surface lies on the top, over the whole
/// rectangle, with its normal at the viewer, in ONE Undo step.
#[test]
fn a_rectangle_over_a_box_top_gives_a_surface_on_the_top() {
    let mut a = top(BOX);
    let before = steps(&a);
    typed(&mut a, "Drape\n");
    let ask = a.curve_tool_prompt().unwrap();
    assert_eq!(
        ask,
        "First corner of area to drape ( AutoSpacing=Yes  Spacing=1  AutoDetectMaxDepth=Yes ):"
    );
    typed(&mut a, "Spacing=0.05\n2,1.5,0\n");
    assert!(a
        .curve_tool_prompt()
        .unwrap()
        .starts_with("Opposite corner"));
    typed(&mut a, "0,0.5,0\n");
    assert_eq!(
        said(&a),
        "Drape: surface added through 41 x 21 points; measured deviation under 1e-09 along \
         the view"
    );
    let s = made(&a);
    assert_eq!((s.order, s.count, s.rational), ([4, 4], [41, 21], false));
    assert!(s.cvs.chunks(4).all(|p| (p[2] - 3.0).abs() < 1e-12));
    for (u, v) in [(0.0, 0.0), (2.0, 0.0), (0.0, 1.0), (2.0, 1.0), (0.3, 0.71)] {
        assert!(near(at(&s, u, v), [u, 0.5 + v, 3.0], 1e-12), "{u} {v}");
    }
    let normal = crate::app::dir::surface_frame(&s, 1.0, 0.5).unwrap().1;
    assert!(near(normal, [0.0, 0.0, 1.0], 1e-12), "{normal:?}");
    assert_eq!(steps(&a), before + 1);
    typed(&mut a, "Undo\n");
    assert_eq!((surfaces(&a).len(), a.scene.doc.objects.len()), (0, 1));
    typed(&mut a, "Redo\n");
    assert_eq!(surfaces(&a), [s]);
}

/// AutoSpacing=Yes: the control points are `Spacing` apart, and Spacing leaves it on. No: U
/// and V are the control points along the view's right and up, whatever Spacing was.
#[test]
fn spacing_and_the_counts_set_the_control_points() {
    let mut a = top(BOX);
    let ask = |a: &App| a.curve_tool_prompt().unwrap();
    typed(&mut a, "Drape\nSpacing=0.25\n");
    assert!(ask(&a).contains("( AutoSpacing=Yes  Spacing=0.25  AutoDetect"));
    typed(&mut a, "0,0,0\n2,1,0\n");
    let s = made(&a);
    assert_eq!(s.count, [9, 5], "{}", said(&a));
    // Inside, where the knots are even, the control points themselves are 0.25 apart.
    let x = |i: usize| s.cvs[4 * (i * s.count[1] + 2)];
    assert!((x(5) - x(4) - 0.25).abs() < 1e-12, "{} {}", x(4), x(5));
    typed(&mut a, "Undo\nDrape\nSpacing=0.25\nAutoSpacing=No\n");
    assert!(
        ask(&a).contains("( AutoSpacing=No  U=10  V=10  AutoDetect"),
        "{}",
        ask(&a)
    );
    typed(&mut a, "0,0,0\n2,1,0\n");
    assert_eq!(made(&a).count, [10, 10]);
    // The corners in the other order give the same surface, its normal at the viewer.
    for corners in ["0,0,0\n2,1,0", "2,1,0\n0,0,0", "2,0,0\n0,1,0"] {
        typed(
            &mut a,
            &format!("Undo\nDrape\nAutoSpacing=No\nU=5\nV=7\n{corners}\n"),
        );
        let s = made(&a);
        assert_eq!(s.count, [5, 7], "{}", said(&a));
        for (u, v) in [(0.0, 0.0), (2.0, 1.0), (0.3, 0.71)] {
            assert!(near(at(&s, u, v), [u, v, 3.0], 1e-12), "{corners} {u} {v}");
        }
        assert!(crate::app::dir::surface_frame(&s, 1.0, 0.5).unwrap().1[2] > 0.99);
    }
}

/// The issue's second test.
#[test]
fn an_empty_rectangle_reports_nothing_to_drape() {
    let mut a = top(BOX);
    let before = steps(&a);
    typed(&mut a, "Drape\n5,5,0\n8,8,0\n");
    assert_eq!(said(&a), "Drape: nothing to drape; nothing added");
    assert_eq!((surfaces(&a).len(), steps(&a)), (0, before));
    assert!(a.crv_tool.is_none());
}

/// Beside the objects the surface goes down to where they end, or to the picked depth.
#[test]
fn the_surface_falls_to_the_maximum_depth_beside_the_objects() {
    let mut a = top(BOX);
    typed(&mut a, "Drape\nSpacing=1\n-2,-2,0\n4,4,0\n");
    assert!(
        said(&a).starts_with("Drape: surface added through 7 x 7 points; measured deviation "),
        "{}",
        said(&a)
    );
    let tail = "; 40 of the points are over no object, at the maximum depth";
    assert!(said(&a).ends_with(tail), "{}", said(&a));
    assert!(deviation(&a) > 0.1, "the walls cannot be followed");
    let s = made(&a);
    for i in 0..7 {
        for j in 0..7 {
            let on = (2..=4).contains(&i) && (2..=4).contains(&j);
            let want = [i as f64 - 2.0, j as f64 - 2.0, if on { 3.0 } else { 0.0 }];
            assert!(near(at(&s, i as f64, j as f64), want, 1e-12), "{want:?}");
        }
    }
    typed(
        &mut a,
        "Undo\nDrape\nSpacing=1\nAutoDetectMaxDepth=No\n-2,-2,0\n4,4,0\n",
    );
    let ask = a.curve_tool_prompt().unwrap();
    assert!(ask.starts_with("Point at the maximum depth"), "{ask}");
    typed(&mut a, "7,7,-5\n");
    let s = made(&a);
    assert!(near(at(&s, 0.0, 0.0), [-2.0, -2.0, -5.0], 1e-12));
    assert!(near(at(&s, 3.0, 3.0), [1.0, 1.0, 3.0], 1e-12));
    // Nothing is nearer than a depth above the box.
    typed(&mut a, "Undo\n");
    let before = steps(&a);
    typed(
        &mut a,
        "Drape\nAutoDetectMaxDepth=No\n0,0,0\n2,2,0\n0,0,4\n",
    );
    assert_eq!(
        said(&a),
        "Drape: nothing to drape nearer than the maximum depth; nothing added"
    );
    assert_eq!((surfaces(&a).len(), steps(&a)), (0, before));
    // Yes at the last question answers it.
    typed(
        &mut a,
        "Drape\nAutoDetectMaxDepth=No\n0,0,0\n2,2,0\nAutoDetectMaxDepth=Yes\n",
    );
    assert!(near(at(&made(&a), 1.0, 1.0), [1.0, 1.0, 3.0], 1e-12));
}

/// The rays look along the view: from the front the box is draped at y = 0, and the depth
/// beside it is its back, y = 2.
#[test]
fn the_active_view_is_draped() {
    let mut a = top(BOX);
    view(&mut a, "Front");
    typed(&mut a, "Drape\nSpacing=1\n-1,-7,1\n4,9,5\n");
    let s = made(&a);
    assert!(
        near(at(&s, 2.0, 1.0), [1.0, 0.0, 2.0], 1e-12),
        "{}",
        said(&a)
    );
    assert!(near(at(&s, 5.0, 4.0), [4.0, 2.0, 5.0], 1e-12));
    let normal = crate::app::dir::surface_frame(&s, 2.0, 0.0).unwrap().1;
    assert!(normal[1] < 0.0, "{normal:?}");
}

/// Hidden and locked objects are ignored: the object below them is draped.
#[test]
fn hidden_and_locked_objects_are_ignored() {
    let mut a = top(BOX);
    for z in [5, 6] {
        let plane = format!("MeshPlane\nXCount=1\nYCount=1\n0,0,{z}\n2,2,{z}\n");
        typed(&mut a, &plane);
    }
    a.scene.selected = vec![2];
    typed(&mut a, "Hide\n");
    a.scene.selected = vec![1];
    typed(&mut a, "Lock\n");
    assert_eq!(a.scene.doc.locked.len(), 1, "{}", said(&a));
    view(&mut a, "Top");
    typed(&mut a, "Drape\n0,0,0\n2,2,0\n");
    assert!(near(at(&made(&a), 1.0, 1.0), [1.0, 1.0, 3.0], 1e-12));
    typed(&mut a, "Undo\nUnlock\n");
    assert!(a.scene.doc.locked.is_empty());
    typed(&mut a, "Drape\n0,0,0\n2,2,0\n");
    assert!(near(at(&made(&a), 1.0, 1.0), [1.0, 1.0, 5.0], 1e-12));
}

/// An exact ball on nothing (exact kernel): the points are on it, the reported deviation
/// is what an independent sampling finds, and a finer Spacing makes it smaller.
#[test]
fn a_ball_is_draped_with_its_deviation_told() {
    if !cfg!(feature = "exact") {
        return;
    }
    let mut a = top("Sphere\n0,0,0\n2\n");
    let ball = |x: f64, y: f64| (4.0 - x * x - y * y).sqrt();
    let mut last = f64::INFINITY;
    for (spacing, n) in [(0.5, 5), (0.25, 9), (0.1, 21)] {
        typed(
            &mut a,
            &format!("Drape\nSpacing={spacing}\n-1,-1,0\n1,1,0\n"),
        );
        let s = made(&a);
        assert_eq!(s.count, [n, n]);
        let mut most = 0.0f64;
        for i in 0..2 * n - 1 {
            for j in 0..2 * n - 1 {
                let (u, v) = (0.5 * spacing * i as f64, 0.5 * spacing * j as f64);
                let p = at(&s, u, v);
                let off = (p[2] - ball(p[0], p[1])).abs();
                assert!(
                    i % 2 + j % 2 > 0 || off < 1e-9,
                    "a point off the ball: {p:?}"
                );
                most = most.max(off);
            }
        }
        let told = deviation(&a);
        assert!((told - most).abs() < 1e-5 * most, "{told}, not {most}");
        assert!(told < 0.5 * last, "{told} after {last}");
        last = told;
        typed(&mut a, "Undo\n");
    }
    // Beside the ball the surface goes down to its bottom.
    typed(&mut a, "Drape\n-3,-3,0\n3,3,0\n");
    assert!(near(at(&made(&a), 0.0, 0.0), [-3.0, -3.0, -2.0], 1e-9));
}

/// A block with an exact solid in it is refused by name, unless it is locked and so ignored
/// (exact kernel).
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
    typed(&mut a, "Drape\n0,0,0\n2,2,0\n");
    let why = "is a block with a solid in it, which is not implemented yet; nothing added";
    assert!(said(&a).contains(why), "{}", said(&a));
    assert_eq!((surfaces(&a).len(), steps(&a)), (0, before));
    a.scene.selected = vec![0];
    typed(&mut a, "Lock\nDrape\n0,0,0\n2,2,0\n");
    assert_eq!(said(&a), "Drape: nothing to drape; nothing added");
}

#[test]
fn what_cannot_be_done_is_said_and_asked_again() {
    let mut a = top(BOX);
    let before = steps(&a);
    a.scene.camera_mut().parallel = false;
    typed(&mut a, "Drape\n0,0,0\n2,2,0\n");
    let perspective = "Drape in a perspective view is not implemented yet; use a parallel view";
    assert_eq!(said(&a), perspective);
    a.scene.camera_mut().parallel = true;
    typed(&mut a, "0,2,0\n");
    let flat = "Drape: the rectangle has no area; nothing added";
    assert_eq!(said(&a), flat);
    for bad in ["Spacing=0", "Spacing=-1", "Spacing=a", "-3"] {
        typed(&mut a, &format!("{bad}\n"));
        assert_eq!(said(&a), "Spacing needs a number above 0, as Spacing=2");
    }
    typed(&mut a, "AutoSpacing=7\n");
    assert_eq!(said(&a), "AutoSpacing is Yes or No");
    let many = "Drape: more than 10000 points, or 200 along a side; use a wider Spacing";
    for (spacing, corner) in [("0.018", "2,2,0"), ("0.0099", "2,0.02,0")] {
        typed(&mut a, &format!("Spacing={spacing}\n{corner}\n"));
        assert_eq!(said(&a), many);
    }
    typed(&mut a, "what\n");
    assert_eq!(said(&a), "Unknown answer \"what\"");
    assert_eq!((surfaces(&a).len(), steps(&a)), (0, before));
    for (bad, say) in [
        ("U=5", "U and V are for AutoSpacing=No"),
        ("AutoSpacing=No\nU=3", "U is a whole number from 4 to 200"),
        ("V=201", "V is a whole number from 4 to 200"),
        ("V=4.5", "V is a whole number from 4 to 200"),
        ("U", "U is a whole number from 4 to 200"),
        ("Spacing=2", "Spacing is for AutoSpacing=Yes"),
        ("7", "Type the counts as U=10 and V=10"),
        (
            "U=101\nV=100\n2,2,0",
            "Drape: more than 10000 points, or 200 along a side; use smaller U and V",
        ),
    ] {
        typed(&mut a, &format!("{bad}\n"));
        assert_eq!(said(&a), say, "{bad}");
    }
    assert_eq!((surfaces(&a).len(), steps(&a)), (0, before));
    // The first corner still stands; without a value an option changes over; a number alone
    // is the spacing.
    typed(&mut a, "AutoSpacing\n0.5\n");
    let ask = a.curve_tool_prompt().unwrap();
    assert!(ask.contains("AutoSpacing=Yes  Spacing=0.5 "), "{ask}");
    typed(&mut a, "2,2,0\n");
    assert_eq!(made(&a).count, [5, 5], "{}", said(&a));
    // Esc and Enter leave the document as it is.
    typed(&mut a, "Drape\n0,0,0\n\u{1b}");
    typed(&mut a, "Drape\n0,0,0\n\n");
    assert!(a.crv_tool.is_none());
    assert_eq!((surfaces(&a).len(), steps(&a)), (1, before + 1));
}

/// The rectangle is drawn square to the view, and stays while the depth is asked for.
#[test]
fn the_rectangle_stays_while_the_depth_is_picked() {
    let mut a = top(BOX);
    typed(&mut a, "Drape\nAutoDetectMaxDepth=No\n0,0,1\n");
    assert!(a.curve_tool_wires(None).is_empty());
    let want = [[0., 0., 1.], [2., 0., 1.], [2., 1., 1.], [0., 1., 1.]];
    let w = a.curve_tool_wires(Some([2.0, 1.0, 9.0]));
    assert!((0..5).all(|k| near(w[0][k], want[k % 4], 1e-12)), "{w:?}");
    typed(&mut a, "2,1,9\n");
    assert_eq!(a.curve_tool_wires(Some([7.0, 7.0, 7.0])), w);
}

/// The row Surface > Create Directly or from Curves > Drape exists once and is enabled,
/// and the command has a help line.
#[test]
fn drape_is_on_the_menu_and_has_a_help_line() {
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().expect("chrome on").menus();
    let (_, menu) = menus.iter().find(|(m, _)| m == "Surface").expect("Surface");
    let rows = (menu.iter())
        .find_map(|r| match r {
            MenuRow::Submenu { label, rows, .. } if label == "Create Directly or from Curves" => {
                Some(rows)
            }
            _ => None,
        })
        .expect("Create Directly or from Curves");
    let found: Vec<_> = (rows.iter())
        .filter_map(|r| match r {
            MenuRow::Item {
                label,
                command: Some(c),
                enabled,
            } if c == "drape" => Some((label.as_str(), *enabled)),
            _ => None,
        })
        .collect();
    assert_eq!(found, [("Drape", true)]);
    let help = crate::help_lines::HELP.iter().find(|(n, _)| *n == "Drape");
    assert!(help.is_some_and(|(_, line)| line.contains("AutoSpacing")));
}
