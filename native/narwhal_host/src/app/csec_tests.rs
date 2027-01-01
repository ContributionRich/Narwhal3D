// SPDX-License-Identifier: GPL-3.0-or-later
//! CSec's tests (#1869).
use super::*;
use crate::app::tests::{app, typed};

fn undos(a: &App) -> usize {
    (a.history.authority.as_ref()).map_or(0, |x| x.doc.undo_count())
}
fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}
fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap()
}
fn select(a: &mut App, ks: &[u32]) {
    a.scene.selected = ks.to_vec();
    a.sync();
}
fn count(a: &App) -> usize {
    a.scene.doc.objects.len()
}
fn curve(a: &App, k: usize) -> NurbsCurve {
    match &a.scene.doc.objects[k].geometry {
        Geometry::Curve(c) => c.clone(),
        g => panic!("not a curve: {g:?}"),
    }
}
/// The places the cubic was interpolated through: its own points at its knots.
fn through(c: &NurbsCurve) -> Vec<P3> {
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
    let (t0, t1) = n.domain();
    let mut ts: Vec<f64> = (c.knots.iter().copied())
        .filter(|t| (t0..=t1).contains(t))
        .collect();
    ts.dedup();
    ts.into_iter().map(|t| n.point(t)).collect()
}
fn same(a: &[P3], b: &[P3]) -> bool {
    a.len() == b.len() && (a.iter().zip(b)).all(|(p, q)| away(*p, *q) < 1e-11)
}
/// The front construction plane: its Z axis points at the viewer.
fn front(a: &mut App) {
    a.scene.camera_mut().cplane = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];
}
/// Draws with world coordinates, then goes back to the front construction plane.
fn draw(a: &mut App, text: &str) {
    a.scene.camera_mut().cplane = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    typed(a, text);
    front(a);
}
/// Vertical lines from z 0 to 5 at the corners of a square, seen from the front.
fn posts() -> App {
    let mut a = app();
    typed(
        &mut a,
        "Line\n0,0,0\n0,0,5\nLine\n4,0,0\n4,0,5\nLine\n4,4,0\n4,4,5\nLine\n0,4,0\n0,4,5\n",
    );
    assert_eq!(count(&a), 4, "{}", said(&a));
    front(&mut a);
    a
}
const LEVEL: [P3; 5] = [
    [0., 0., 2.],
    [4., 0., 2.],
    [4., 4., 2.],
    [0., 4., 2.],
    [0., 0., 2.],
];

/// Acceptance 1, closed: one line across four vertical profiles makes one closed cubic
/// through the four exact crossings, in the order the profiles were selected.
#[test]
fn four_profiles_crossed_by_one_line_give_one_closed_curve() {
    let mut a = posts();
    select(&mut a, &[]);
    typed(&mut a, "CSec\n");
    assert_eq!(
        a.prompt(),
        "Select profile curves in order. Press Enter when done:"
    );
    select(&mut a, &[0, 1, 2, 3]);
    typed(&mut a, "\n");
    assert_eq!(a.prompt(), "Start of section line:");
    assert!(a.scene.selected.is_empty());
    typed(&mut a, "-1,0,2\n");
    assert_eq!(a.prompt(), "End of section line:");
    typed(&mut a, "5,0,2\n");
    assert_eq!(a.prompt(), "Start of section line. Press Enter when done:");
    assert_eq!(count(&a), 4, "nothing is added before Enter");
    typed(&mut a, "\n");
    assert_eq!(last(&a), "CSec: 1 section curve added (1 closed, 0 open)");
    assert_eq!(count(&a), 5);
    let c = curve(&a, 4);
    assert_eq!(c.order, 4);
    assert!(same(&through(&c), &LEVEL), "{:?}", through(&c));

    // Another order of the profiles is another curve.
    select(&mut a, &[0, 2, 1, 3]);
    typed(&mut a, "CSec\n-1,0,2\n5,0,2\n\n");
    let p = through(&curve(&a, 5));
    let want = [LEVEL[0], LEVEL[2], LEVEL[1], LEVEL[3], LEVEL[0]];
    assert!(same(&p, &want), "{p:?}");
}

/// Acceptance 1, open: profiles in the cutting plane itself are met where they meet the
/// section line; crossings on one straight line give an open curve.
#[test]
fn profiles_in_the_cutting_plane_are_met_by_the_line_itself() {
    let mut a = app();
    typed(
        &mut a,
        "Line\n0,0,0\n0,0,5\nLine\n2,0,0\n2,0,5\nLine\n5,0,0\n5,0,5\nLine\n6,0,0\n7,0,5\n",
    );
    select(&mut a, &[0, 1, 2, 3]);
    typed(&mut a, "CSec\n-1,0,1\n9,0,1\n\n");
    assert_eq!(last(&a), "CSec: 1 section curve added (0 closed, 1 open)");
    let p = through(&curve(&a, 4));
    assert!(away(p[0], [0., 0., 1.]) < 1e-11, "{p:?}");
    assert!(away(*p.last().unwrap(), [6.2, 0., 1.]) < 1e-11, "{p:?}");
    let c = curve(&a, 4);
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
    for x in [2.0, 5.0] {
        let at = narwhal_pure_core::nearest::search(&n, [x, 0., 1.], false);
        assert!(at.distance < 1e-9, "{x}");
    }
    // One that is only partly in that plane, and level with the line away from it, is missed.
    typed(&mut a, "Polyline\n3,0,3\n3,0,5\n3,4,5\n3,4,0\n\n");
    assert_eq!(count(&a), 6, "{}", said(&a));
    select(&mut a, &[0, 5]);
    typed(&mut a, "CSec\n-1,0,1\n9,0,1\n");
    assert!(last(&a).contains("the line misses '"), "{}", last(&a));
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    // Above them the line meets none, and along one of them it meets no single place.
    select(&mut a, &[0, 1]);
    typed(&mut a, "CSec\n-1,0,6\n9,0,6\n");
    assert!(last(&a).contains("no section added: the line misses '"));
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    typed(&mut a, "Line\n0,1,1\n4,1,1\n");
    select(&mut a, &[0, 6]);
    typed(&mut a, "CSec\n-1,1,1\n9,1,1\n");
    assert!(
        last(&a).contains("runs along the section line"),
        "{}",
        last(&a)
    );
}

/// Rational profiles: circles of radius 2 and 3 about the origin are met at exactly
/// x = 1 on the upper side, where the line stops short of their lower side.
#[test]
fn arcs_are_met_exactly_and_only_between_the_ends_of_the_line() {
    let mut a = app();
    typed(
        &mut a,
        "Circle\n0,0,0\n2\nCircle\n0,0,0\n3\nLine\n-5,7,0\n5,9,0\n",
    );
    select(&mut a, &[0, 1, 2]);
    typed(&mut a, "CSec\n1,0,0\n1,20,0\n");
    typed(&mut a, "\n");
    assert_eq!(last(&a), "CSec: 1 section curve added (0 closed, 1 open)");
    let p = through(&curve(&a, 3));
    assert!(away(p[0], [1., 3f64.sqrt(), 0.]) < 1e-11, "{p:?}");
    assert!(away(*p.last().unwrap(), [1., 8.2, 0.]) < 1e-11, "{p:?}");

    // Through both sides there are two places to choose from: refused by name.
    let name = a.label_of(hd::Id(a.scene.doc.objects[1].id));
    select(&mut a, &[0, 1, 2]);
    typed(&mut a, "CSec\n1,-2.5,0\n1,20,0\n");
    let first = a.label_of(hd::Id(a.scene.doc.objects[0].id));
    let want = format!("the line meets '{first}' at 2 places; choosing one of them is not");
    assert!(last(&a).contains(&want), "{}", last(&a));
    assert!(!last(&a).contains(&name), "{}", last(&a));
    // Past its end the line does not go on to the third profile.
    typed(&mut a, "1,0,0\n1,8,0\n");
    let line = a.label_of(hd::Id(a.scene.doc.objects[2].id));
    let missed = format!("CSec: no section added: the line misses '{line}'");
    assert_eq!(last(&a), missed);
    // A circle's own start, where it also ends, is one place.
    typed(&mut a, "0,0,0\n21,0,0\n");
    assert_eq!(last(&a), missed);
}

/// Acceptance 2: a line that misses one profile adds nothing for that line and says why;
/// the other lines are kept, all of them in ONE Undo step.
#[test]
fn a_missed_profile_adds_nothing_and_the_run_is_one_undo_step() {
    let mut a = posts();
    draw(&mut a, "Line\n2,6,0\n2,6,3\n");
    let short = a.label_of(hd::Id(a.scene.doc.objects[4].id));
    let before = undos(&a);
    select(&mut a, &[0, 1, 2, 4, 3]);
    typed(&mut a, "CSec\n-1,0,1\n5,0,1\n-1,0,4\n5,0,4\n");
    assert_eq!(
        last(&a),
        format!("CSec: no section added: the line misses '{short}'")
    );
    assert_eq!(a.prompt(), "Start of section line. Press Enter when done:");
    typed(&mut a, "-1,0,2\n5,0,2.5\n\n");
    assert_eq!(last(&a), "CSec: 2 section curves added (2 closed, 0 open)");
    assert_eq!((count(&a), undos(&a)), (7, before + 1));
    let p = through(&curve(&a, 6));
    assert!(away(p[3], [2., 6., 2.25]) < 1e-11, "{p:?}");
    typed(&mut a, "Undo\n");
    assert_eq!(count(&a), 5);
    typed(&mut a, "Redo\n");
    assert_eq!(count(&a), 7);
}

/// Esc and a run without a section leave the document and its Undo list alone; a start
/// that was not finished is dropped by Enter.
#[test]
fn esc_and_an_empty_run_change_nothing() {
    let mut a = posts();
    let before = undos(&a);
    select(&mut a, &[0, 1, 2, 3]);
    typed(&mut a, "CSec\n-1,0,2\n5,0,2\n-1,0,3\n");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    assert!(a.crv_tool.is_none());
    assert_eq!((count(&a), undos(&a)), (4, before));
    select(&mut a, &[0, 1, 2, 3]);
    typed(&mut a, "CSec\n-1,0,2\n\n");
    assert_eq!(last(&a), "CSec: no sections; nothing added");
    assert_eq!((count(&a), undos(&a)), (4, before));
}

/// What cannot be used is refused by name and its step stays open.
#[test]
fn bad_answers_are_refused_by_name() {
    let mut a = posts();
    typed(&mut a, "Point\n9,9,9\n");
    let point = a.label_of(hd::Id(a.scene.doc.objects[4].id));
    select(&mut a, &[0, 4]);
    typed(&mut a, "CSec\n");
    let want = format!("CSec: '{point}' is not a curve; select profile curves");
    assert_eq!(last(&a), want);
    select(&mut a, &[0]);
    typed(&mut a, "\n");
    assert_eq!(last(&a), "CSec: select at least two profile curves");
    select(&mut a, &[0, 1]);
    typed(&mut a, "\n");
    // No line, and a line along the construction plane's Z axis.
    for end in ["-1,0,2", "-1,7,2"] {
        typed(&mut a, &format!("-1,0,2\n{end}\n"));
        assert!(last(&a).contains("pick another end"), "{}", last(&a));
        assert_eq!(a.prompt(), "End of section line:");
        typed(&mut a, "5,0,2\n");
    }
    typed(&mut a, "\n");
    assert_eq!(last(&a), "CSec: 2 section curves added (0 closed, 2 open)");

    // Two profiles that touch each other on the line.
    draw(&mut a, "Line\n0,0,2\n3,3,4\n");
    select(&mut a, &[0, 7, 1]);
    typed(&mut a, "CSec\n-1,0,2\n5,0,2\n");
    assert!(
        last(&a).contains("meet the line at the same place"),
        "{}",
        last(&a)
    );
}

/// The sections made so far and the line being drawn are shown.
#[test]
fn sections_and_the_running_line_are_previewed() {
    let mut a = posts();
    select(&mut a, &[0, 1, 2, 3]);
    typed(&mut a, "CSec\n");
    assert!(a.curve_tool_wires(Some([5., 0., 3.])).is_empty());
    typed(&mut a, "-1,0,2\n5,0,2\n-1,0,3\n");
    let wires = a.curve_tool_wires(Some([5., 0., 3.]));
    assert_eq!(wires.len(), 2);
    assert!(wires[0].len() > 8 && wires[0].iter().all(|p| (p[2] - 2.).abs() < 1e-9));
    assert_eq!(wires[1], [[-1., 0., 3.], [5., 0., 3.]]);
}

#[test]
fn csec_is_on_the_curve_menu() {
    use narwhal_host_chrome::content::MenuRow;
    let mut a = app();
    a.width = 1280;
    a.enable_chrome().unwrap();
    a.resize(1280, 800);
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let (_, menu) = menus.iter().find(|(name, _)| name == "Curve").unwrap();
    let rows = menu.iter().find_map(|row| match row {
        MenuRow::Submenu { label, rows, .. } if label == "Derive and Extract" => Some(rows),
        _ => None,
    });
    let row = rows.unwrap().iter().find_map(|row| match row {
        MenuRow::Item {
            label,
            command: Some(command),
            enabled,
            ..
        } if command == "csec" => Some((label.clone(), *enabled)),
        _ => None,
    });
    assert_eq!(row, Some(("Cross-Section Curves".to_string(), true)));
    a.run_chrome_command("csec");
    assert_eq!(
        a.prompt(),
        "Select profile curves in order. Press Enter when done:"
    );
    assert!(crate::help_lines::help_line("CSec").is_some());
}
