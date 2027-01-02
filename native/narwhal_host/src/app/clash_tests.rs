// SPDX-License-Identifier: GPL-3.0-or-later
//! Clash (#1987).
use super::*;
use crate::app::tests::{app, typed};

fn undos(a: &App) -> usize {
    (a.history.authority.as_ref()).map_or(0, |x| x.doc.undo_count())
}
fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}
/// What the command said since `from` lines.
fn since(a: &App, from: usize) -> String {
    a.hud.cmd.transcript()[from..].join("\n")
}
fn select(a: &mut App, ks: &[u32]) {
    a.scene.selected = ks.to_vec();
    a.sync();
}
fn name(a: &App, k: usize) -> String {
    a.label_of(hd::Id(a.scene.doc.objects[k].id))
}
#[cfg(feature = "exact")]
fn points(a: &App) -> Vec<P3> {
    (a.scene.doc.objects.iter())
        .filter_map(|o| match o.geometry {
            Geometry::Point(p) => Some(p),
            _ => None,
        })
        .collect()
}
/// Runs Clash on the objects `one` and `two` with `options`, and gives what it said.
#[cfg(feature = "exact")]
fn clash(a: &mut App, one: &[u32], two: &[u32], options: &str) -> String {
    select(a, &[]);
    typed(a, &format!("Clash\n{options}"));
    select(a, one);
    typed(a, "\n");
    select(a, two);
    let from = a.hud.cmd.transcript().len();
    typed(a, "\n");
    assert!(a.crv_tool.is_none(), "{}", said(a));
    since(a, from)
}

/// Acceptance: two boxes 1 apart are free of a clash at 0.5 and clash at 1.5, with the
/// closest points on the facing faces x = 2 and x = 3. ONE Undo step for the points, none
/// without them, and Redo brings them back.
#[cfg(feature = "exact")]
#[test]
fn two_boxes_one_apart_clash_only_at_a_larger_distance() {
    let mut a = app();
    typed(&mut a, "Box\n0,0,0\n2,2,0\n2\nBox\n3,0,0\n5,2,0\n2\n");
    assert_eq!(a.scene.doc.objects.len(), 2, "{}", said(&a));
    let before = undos(&a);
    let none = clash(&mut a, &[0], &[1], "Distance=0.5\nMarkPoints=Yes\n");
    assert!(none.contains("Clash: 0 clashes at Distance=0.5"), "{none}");
    assert!(a.scene.selected.is_empty());
    assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, before));

    let one = clash(&mut a, &[0], &[1], "Distance=1.5\nMarkPoints=No\n");
    let pair = format!("'{}' and '{}' are 1 apart", name(&a, 0), name(&a, 1));
    assert!(one.contains("Clash: 1 clash at Distance=1.5"), "{one}");
    assert!(one.contains(&pair), "{one}");
    assert_eq!(a.scene.selected, [0, 1]);
    assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, before));

    clash(&mut a, &[0], &[1], "MarkPoints=Yes\n");
    let marks = points(&a);
    assert_eq!(marks.len(), 2, "{}", said(&a));
    for (p, x) in marks.iter().zip([2.0, 3.0]) {
        assert!((p[0] - x).abs() < 1e-9, "{marks:?}");
        assert!(
            (1..3).all(|k| (-1e-9..=2.0 + 1e-9).contains(&p[k])),
            "{marks:?}"
        );
        assert!((p[1] - marks[0][1]).abs() < 1e-9 && (p[2] - marks[0][2]).abs() < 1e-9);
    }
    assert_eq!(a.scene.selected, [0, 1], "the objects, not the points");
    assert_eq!(undos(&a), before + 1);
    typed(&mut a, "Undo\n");
    assert_eq!(a.scene.doc.objects.len(), 2);
    typed(&mut a, "Redo\n");
    assert_eq!(points(&a), marks);
}

/// Acceptance: a cylinder that overlaps a box is found at Distance 0; so are boxes that only
/// touch, a solid or a curve inside another, and a ball pushed through the middle of a face. Exactly
/// `Distance` apart counts.
#[cfg(feature = "exact")]
#[test]
fn what_overlaps_touches_or_lies_inside_clashes_at_zero() {
    let mut a = app();
    typed(&mut a, "Box\n0,0,0\n4,4,0\n4\n");
    typed(&mut a, "Cylinder\n4,2,1\n1\n2\n");
    typed(&mut a, "Box\n4,0,0\n6,1,0\n1\n");
    typed(&mut a, "Sphere\n2,2,2\n0.5\n");
    typed(&mut a, "Sphere\n2,-0.3,2\n0.5\n");
    typed(&mut a, "Sphere\n2,-3,2\n1\n");
    typed(&mut a, "Line\n1,1,1\n3,1,1\n");
    assert_eq!(a.scene.doc.objects.len(), 7, "{}", said(&a));
    for k in [1, 2, 3, 4, 6] {
        for (one, two) in [([0], [k]), ([k], [0])] {
            let got = clash(&mut a, &one, &two, "Distance=0\nMarkPoints=No\n");
            let pair = [name(&a, one[0] as usize), name(&a, two[0] as usize)];
            let line = format!("'{}' and '{}' touch or overlap", pair[0], pair[1]);
            assert!(got.contains("Clash: 1 clash at Distance=0"), "{k}: {got}");
            assert!(got.contains(&line), "{k}: {got}");
        }
    }
    let far = clash(&mut a, &[0], &[5], "Distance=1.999\n");
    assert!(far.contains("0 clashes"), "{far}");
    let just = clash(&mut a, &[0], &[5], "Distance=2\n");
    assert!(just.contains("1 clash "), "{just}");
}

/// Only pairs across the sets are checked and only those that clash are selected; a place
/// both objects share is marked once. Curves take part.
#[cfg(feature = "exact")]
#[test]
fn only_pairs_across_the_sets_are_checked_and_selected() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n4,0,0\nLine\n1,-1,0\n1,1,0\n");
    typed(&mut a, "Line\n3,-1,0\n3,1,0\nLine\n0,9,0\n4,9,0\n");
    clash(&mut a, &[0, 1], &[2, 3], "MarkPoints=No\n");
    assert_eq!(a.scene.selected, [0, 2]);
    let got = clash(&mut a, &[0, 1], &[2, 3], "MarkPoints=Yes\n");
    assert!(got.contains("Clash: 1 clash at Distance=0"), "{got}");
    let marks = points(&a);
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert!((0..3).all(|k| (marks[0][k] - [3.0, 0.0, 0.0][k]).abs() < 1e-7));
    assert_eq!(a.scene.selected, [0, 2]);
}

/// Acceptance: the same object in both sets, an empty set and what has no exact shape are
/// refused by name, and nothing changes. What was typed for the options is kept.
#[test]
fn an_empty_set_a_repeated_object_and_a_mesh_are_refused() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n4,0,0\nLine\n2,-1,0\n2,1,0\n");
    typed(&mut a, "MeshBox\n0,0,0\n2,3,0\n4\n1\n1\n1\nPoint\n0,0,0\n");
    assert_eq!(a.scene.doc.objects.len(), 4, "{}", said(&a));
    let before = undos(&a);
    select(&mut a, &[]);
    typed(&mut a, "Clash\n");
    assert_eq!(
        a.prompt(),
        "Select first set of objects. Press Enter when done ( Distance=0  MarkPoints=No ):"
    );
    for (line, says) in [
        ("Distance", "Clash: type Distance=<distance>"),
        ("Distance=-1", "Clash: Distance must be a number, 0 or more"),
        (
            "Distance=inf",
            "Clash: Distance must be a number, 0 or more",
        ),
        ("MarkPoints=Maybe", "Clash: MarkPoints must be Yes or No"),
    ] {
        let from = a.hud.cmd.transcript().len();
        typed(&mut a, &format!("{line}\n"));
        let now = since(&a, from);
        assert!(now.contains(says), "{line}: {now}");
    }
    typed(&mut a, "Distance=0.25\nMarkPoints\n\n");
    assert!(
        said(&a).contains("Clash: the first set is empty"),
        "{}",
        said(&a)
    );
    assert!(a.crv_tool.is_none());

    for (k, what) in [(2, "a mesh"), (3, "a point")] {
        select(&mut a, &[k]);
        typed(&mut a, "Clash\n");
        let line = format!("Clash: '{}' is {what};", name(&a, k as usize));
        assert!(said(&a).contains(&line), "{}", said(&a));
        assert_eq!(
            a.prompt(),
            "Select first set of objects. Press Enter when done ( Distance=0.25  MarkPoints=Yes ):"
        );
        a.curve_tool_cancel();
    }
    assert_eq!((a.scene.doc.objects.len(), undos(&a)), (4, before));
}

#[cfg(feature = "exact")]
#[test]
fn the_second_set_is_checked_like_the_first() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n4,0,0\nLine\n2,-1,0\n2,1,0\n");
    let before = undos(&a);
    select(&mut a, &[0]);
    typed(&mut a, "Clash\n");
    assert!(a.prompt().starts_with("Select second set of objects."));
    assert!(a.scene.selected.is_empty(), "the first set is put aside");
    select(&mut a, &[0, 1]);
    typed(&mut a, "\n");
    let twice = format!("Clash: '{}' is in the first set", name(&a, 0));
    assert!(said(&a).contains(&twice), "{}", said(&a));
    assert!(a.crv_tool.is_some(), "the second set is asked for again");
    select(&mut a, &[]);
    typed(&mut a, "\n");
    assert!(
        said(&a).contains("Clash: the second set is empty"),
        "{}",
        said(&a)
    );
    assert_eq!((a.scene.doc.objects.len(), undos(&a)), (2, before));
}

/// Without the exact kernel nothing is measured, and the command says so.
#[cfg(not(feature = "exact"))]
#[test]
fn a_build_without_the_kernel_says_so() {
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n4,0,0\n");
    select(&mut a, &[0]);
    typed(&mut a, "Clash\n");
    assert!(said(&a).contains("need the exact build"), "{}", said(&a));
    assert!(a.scene.selected == [0] && a.scene.doc.objects.len() == 1);
}

/// Acceptance: reachable from the menu and with a help line.
#[test]
fn it_has_a_help_line_and_an_enabled_menu_row() {
    use narwhal_host_chrome::content::MenuRow;
    fn row(rows: &[MenuRow]) -> Option<bool> {
        rows.iter().find_map(|r| match r {
            MenuRow::Item {
                command: Some(c),
                enabled,
                ..
            } if c == "clash" => Some(*enabled),
            MenuRow::Submenu { rows, .. } => row(rows),
            _ => None,
        })
    }
    assert!(crate::help_lines::help_line(NAME).is_some());
    let mut a = app();
    a.width = 1280;
    a.enable_chrome().unwrap();
    a.resize(1280, 800);
    let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
    let analyze = &menus.iter().find(|(n, _)| n == "Analyze").unwrap().1;
    assert_eq!(row(analyze), Some(true));
    a.run_chrome_command("clash");
    assert!(a.prompt().starts_with("Select first set of objects."));
}
