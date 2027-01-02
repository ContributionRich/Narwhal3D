// SPDX-License-Identifier: GPL-3.0-or-later
//! EditPtOn and PtOffSelected (#91) through the app's own typed lines and mouse input.

use super::tests::{four_views, typed};
use super::App;
use crate::document::{Geometry, NurbsCurve};
use crate::snap;
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::edit_points::edit_parameters;
use narwhal_pure_core::nearest::Nurbs;

/// A degree-3 curve of six control points.
const CURVE: &str = "Curve\n0,0,0\n2,6,0\n6,6,0\n8,-2,0\n12,0,0\n15,5,0\n\n";

/// The top view, without the Gumball's handles in the way of the points.
fn top() -> App {
    let mut a = four_views();
    a.scene.active = 0;
    if a.hud.flag("gumball") {
        a.hud.toggle("gumball");
    }
    a
}

/// [`CURVE`] with its edit points on.
fn on() -> (App, [u8; 16]) {
    let mut a = top();
    typed(&mut a, CURVE);
    a.scene.selected = vec![0];
    typed(&mut a, "EditPtOn\n");
    let id = a.scene.doc.objects[0].id;
    (a, id)
}

fn curve(a: &App, k: usize) -> NurbsCurve {
    match &a.scene.doc.objects[k].geometry {
        Geometry::Curve(c) => c.clone(),
        g => panic!("not a curve: {g:?}"),
    }
}

/// The places on the curve itself that its edit points must have.
fn places(c: &NurbsCurve) -> Vec<P3> {
    let grips = super::grips::closed_curve_grips(c);
    let t = edit_parameters(c.order, &c.knots, &c.cvs, grips).unwrap();
    let n = Nurbs::new(c.order, &c.knots, &c.cvs, true).unwrap();
    t.iter().map(|&t| n.point(t)).collect()
}

fn near(a: P3, b: P3) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < 1e-8)
}

fn all_near(a: &[P3], b: &[P3]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| near(*a, *b))
}

fn at(a: &App, p: P3) -> (f64, f64) {
    snap::project(&a.scene.views[0].camera, p).unwrap()
}

fn drag(a: &mut App, from: P3, to: P3) {
    let (p, q) = (at(a, from), at(a, to));
    a.cursor(p.0, p.1);
    a.press_with(p.0, p.1, false, false);
    for k in 1..=4 {
        let s = f64::from(k) / 4.0;
        a.cursor(p.0 + s * (q.0 - p.0), p.1 + s * (q.1 - p.1));
    }
}

fn said(a: &App, what: &str) -> bool {
    a.hud.cmd.transcript().iter().any(|l| l.contains(what))
}

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn undos(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

/// Points drawn in the top view.
fn drawn(a: &App) -> usize {
    assert_eq!(a.hud.marks.points.len() % 4, 0, "four views");
    a.hud.marks.points.len() / 4
}

#[test]
fn edit_points_lie_on_the_curve_and_change_nothing() {
    assert!(hd::opennurbs_available(), "this test must not skip");
    let mut a = top();
    typed(&mut a, CURVE);
    a.scene.selected = vec![0];
    a.sync();
    assert!(!a.hud.marks.polygon.is_empty(), "the control polygon");
    let (before, steps) = (curve(&a, 0), undos(&a));
    typed(&mut a, "EditPtOn\n");
    assert!(last(&a).ends_with("EditPtOn: edit points on for 1 curve"));
    let id = a.scene.doc.objects[0].id;
    let p = a.control_points(&id);
    assert_eq!(p.len(), 6);
    assert!(all_near(&p, &places(&before)), "{p:?}");
    assert!(!near(p[1], [2.0, 6.0, 0.0]), "not the control point");
    assert_eq!(drawn(&a), 6);
    assert!(a.hud.marks.polygon.is_empty(), "no control polygon");
    assert_eq!((curve(&a, 0), undos(&a)), (before, steps));
    // They stay without the selection, as PointsOn's do.
    a.scene.selected.clear();
    a.sync();
    assert_eq!(drawn(&a), 6);
}

/// The dragged edit point goes where the mouse goes, the others stay, in one Undo step.
#[test]
fn a_mouse_drag_moves_one_edit_point_and_keeps_the_others() {
    let (mut a, id) = on();
    let (before, was, steps) = (curve(&a, 0), a.control_points(&id), undos(&a));
    let to = [was[2][0] + 1.5, was[2][1] + 2.0, 0.0];
    drag(&mut a, was[2], to);
    assert_eq!(a.sel_points, [(id, 2)]);
    // The drag shows the curve that the release makes.
    let (live, ghost) = (a.control_points(&id), a.grip_ghost_wires());
    assert_eq!(curve(&a, 0), before, "nothing is edited yet");
    let (x, y) = at(&a, to);
    a.release(x, y);
    let after = curve(&a, 0);
    let now = a.control_points(&id);
    assert!(all_near(&now, &live), "{now:?} {live:?}");
    assert_eq!(ghost, [crate::tess::sample_curve(&after, 0.0)]);
    assert!(
        (now[2][0] - to[0]).hypot(now[2][1] - to[1]) < 0.3,
        "{now:?}"
    );
    let mut want = was.clone();
    want[2] = now[2];
    assert!(all_near(&places(&after), &want), "the others stay");
    assert_eq!(
        (after.order, &after.knots, after.rational),
        (before.order, &before.knots, before.rational)
    );
    assert_ne!(
        after.cvs[4..8],
        before.cvs[4..8],
        "a neighbour's control point"
    );
    assert_eq!(last(&a), "Moved 1 edit point");
    assert_eq!(undos(&a), steps + 1);
    assert_eq!(a.sel_points, [(id, 2)], "still picked");
    typed(&mut a, "Undo\n");
    assert_eq!(curve(&a, 0), before);
    // Esc leaves the curve alone.
    drag(&mut a, was[2], to);
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    assert_eq!(last(&a), "Drag edit point cancelled");
    assert_eq!(curve(&a, 0), before);
}

/// Move, Rotate, Scale and the Gumball act on the picked edit points.
#[test]
fn commands_and_the_gumball_move_picked_edit_points() {
    let (mut a, id) = on();
    let was = a.control_points(&id);
    let pick = |a: &mut App, k: usize, shift: bool| {
        let (x, y) = at(a, a.control_points(&id)[k]);
        a.click_with(x, y, shift, false);
    };
    pick(&mut a, 1, false);
    pick(&mut a, 4, true);
    assert_eq!(a.sel_points, [(id, 1), (id, 4)]);
    typed(&mut a, "Move\n0,0,0\n1,2,3\n");
    let mut want = was.clone();
    for k in [1, 4] {
        want[k] = [was[k][0] + 1.0, was[k][1] + 2.0, was[k][2] + 3.0];
    }
    assert!(all_near(&places(&curve(&a, 0)), &want), "Move");
    a.sel_points = vec![(id, 3), (id, 5)];
    typed(&mut a, "Rotate\n0,0,0\n90\n");
    for k in [3, 5] {
        want[k] = [-want[k][1], want[k][0], want[k][2]];
    }
    assert!(all_near(&places(&curve(&a, 0)), &want), "Rotate");
    typed(&mut a, "Scale\n0,0,0\n2\n");
    for k in [3, 5] {
        want[k] = want[k].map(|v| 2.0 * v);
    }
    assert!(all_near(&places(&curve(&a, 0)), &want), "Scale");

    // The Gumball stands on the picked edit point; its arrow moves only that one.
    let (mut a, id) = on();
    a.hud.toggle("gumball");
    a.scene.selected.clear();
    a.sync();
    let (x, y) = at(&a, was[2]);
    a.click(x, y);
    assert_eq!(a.sel_points, [(id, 2)]);
    let w = a.gumball_widget(0).expect("gumball");
    assert!(near(w.frame.origin, was[2]), "{:?}", w.frame.origin);
    let h = (w.handles.iter())
        .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
        .unwrap();
    let (hx, hy) = at(&a, h.hot[0][h.hot[0].len() / 2]);
    a.cursor(hx, hy);
    a.press_with(hx, hy, false, false);
    for k in 1..=8 {
        a.cursor(hx + 4.0 * f64::from(k), hy);
    }
    eprintln!(
        "DBG {:?} {:?} {:?} {:?} {:?} {:?}",
        a.gum.is_some(),
        a.grip_drag,
        a.sel_points,
        a.press,
        (hx, hy),
        a.control_points(&id)
            .iter()
            .map(|p| at(&a, *p))
            .collect::<Vec<_>>()
    );
    let live = a.control_points(&id);
    assert!(live[2][0] > was[2][0] + 0.1, "moves live");
    a.release(hx + 32.0, hy);
    let mut want = was.clone();
    want[2][0] = live[2][0];
    assert!(all_near(&places(&curve(&a, 0)), &want), "Gumball");
    assert!(said(&a, "Gumball: moved 1 edit point "), "{}", last(&a));
}

/// A circle has 8 edit points, all on it. The one at the seam keeps it closed, and the
/// weights stay.
#[test]
fn a_circle_stays_closed() {
    let mut a = top();
    typed(&mut a, "Circle\n0,0,0\n5\n");
    a.scene.selected = vec![0];
    typed(&mut a, "EditPtOn\n");
    let id = a.scene.doc.objects[0].id;
    assert_eq!(drawn(&a), 8, "{}", last(&a));
    let (before, was) = (curve(&a, 0), places(&curve(&a, 0)));
    assert!(was.iter().all(|p| (p[0].hypot(p[1]) - 5.0).abs() < 1e-9));
    for k in [0, 3] {
        let p = a.control_points(&id)[k];
        drag(&mut a, p, [p[0] * 1.4, p[1] * 1.4, 0.0]);
        let (x, y) = at(&a, [p[0] * 1.4, p[1] * 1.4, 0.0]);
        a.release(x, y);
        let after = curve(&a, 0);
        let mut want = was.clone();
        want[k] = a.control_points(&id)[k];
        assert!(want[k][0].hypot(want[k][1]) > 6.5, "{want:?}");
        assert!(all_near(&places(&after), &want));
        let w = |c: &NurbsCurve| c.cvs.chunks(4).map(|h| h[3]).collect::<Vec<_>>();
        assert_eq!(w(&after), w(&before));
        let end = |k: usize| [after.cvs[k], after.cvs[k + 1], after.cvs[k + 2]];
        assert!(near(end(0), end(32)), "closed");
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before);
    }
}

/// A periodic curve: its repeated control points are one edit point each.
#[test]
fn a_periodic_curve_stays_periodic() {
    let mut a = top();
    let p = [[0., 0.], [6., 0.], [8., 5.], [3., 8.], [-2., 5.]];
    let g = Geometry::Curve(NurbsCurve {
        order: 4,
        knots: (0..10).map(f64::from).collect(),
        cvs: (0..8)
            .flat_map(|k| [p[k % 5][0], p[k % 5][1], 0.0, 1.0])
            .collect(),
        rational: false,
    });
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
    a.scene.selected = vec![0];
    typed(&mut a, "EditPtOn\n");
    let id = a.scene.doc.objects[0].id;
    assert_eq!(drawn(&a), 5, "{}", last(&a));
    let was = places(&curve(&a, 0));
    a.sel_points = vec![(id, 1)];
    typed(&mut a, "Move\n0,0,0\n0,-3,1\n");
    let after = curve(&a, 0);
    let mut want = was.clone();
    want[1] = [was[1][0], was[1][1] - 3.0, 1.0];
    assert!(all_near(&places(&after), &want));
    assert_eq!(after.cvs[..12], after.cvs[20..], "still periodic");
}

/// A curve shows one kind of points. The picked and hidden ones of the other kind go.
#[test]
fn points_on_and_edit_pt_on_switch_the_kind() {
    let (mut a, id) = on();
    let edit = a.control_points(&id);
    a.sel_points = vec![(id, 1)];
    typed(&mut a, "HidePt\n");
    assert_eq!(drawn(&a), 5, "{}", last(&a));
    a.sel_points = vec![(id, 2)];
    // Again the same kind: nothing is lost.
    typed(&mut a, "EditPtOn\n");
    assert_eq!((drawn(&a), a.sel_points.len()), (5, 1));
    typed(&mut a, "PointsOn\n");
    assert_eq!(drawn(&a), 6);
    assert!(a.sel_points.is_empty());
    assert!(near(a.control_points(&id)[1], [2.0, 6.0, 0.0]));
    assert!(!a.hud.marks.polygon.is_empty());
    a.sel_points = vec![(id, 1)];
    typed(&mut a, "EditPtOn\n");
    assert!(a.sel_points.is_empty());
    assert_eq!(a.control_points(&id), edit);
    typed(&mut a, "PointsOff\n");
    assert_eq!(drawn(&a), 0);
    // And they do not come back as edit points.
    typed(&mut a, "PointsOn\n");
    assert!(near(a.control_points(&id)[1], [2.0, 6.0, 0.0]));
    // With nothing selected PointsOff turns all off.
    typed(&mut a, "EditPtOn\n");
    a.scene.selected.clear();
    typed(&mut a, "PointsOff\n");
    assert_eq!(drawn(&a), 0);
    assert!(a.edit_points.is_empty());
}

/// Edit points of one curve and control points of another move in one Undo step.
#[test]
fn edit_points_and_control_points_move_together() {
    let (mut a, id) = on();
    typed(&mut a, "Line\n0,-5,0\n9,-5,0\n");
    a.scene.selected = vec![1];
    typed(&mut a, "PointsOn\n");
    let line = a.scene.doc.objects[1].id;
    let (was, steps) = (a.control_points(&id), undos(&a));
    a.scene.selected.clear();
    a.sel_points = vec![(id, 0), (line, 1)];
    typed(&mut a, "Move\n0,0,0\n0,0,4\n");
    let mut want = was.clone();
    want[0][2] = 4.0;
    assert!(all_near(&places(&curve(&a, 0)), &want));
    assert_eq!(
        a.control_points(&line),
        [[0.0, -5.0, 0.0], [9.0, -5.0, 4.0]]
    );
    assert_eq!(undos(&a), steps + 1);
}

/// PtOffSelected: the selected objects and those with a selected point, and no others.
#[test]
fn points_off_for_the_selected_only() {
    let (mut a, first) = on();
    typed(&mut a, "Line\n0,-5,0\n9,-5,0\nLine\n0,-7,0\n9,-7,0\n");
    a.scene.selected = vec![1, 2];
    typed(&mut a, "PointsOn\n");
    assert_eq!(drawn(&a), 10);
    let (b, c) = (a.scene.doc.objects[1].id, a.scene.doc.objects[2].id);
    let steps = undos(&a);
    a.scene.selected = vec![1];
    typed(&mut a, "PtOffSelected\n");
    assert!(last(&a).ends_with("PtOffSelected: points off for 1 object"));
    assert_eq!(a.points_on, [first, c], "the others keep theirs");
    assert_eq!(a.scene.selected, [1], "still selected");
    assert_eq!(
        drawn(&a),
        8,
        "nor does the selected line show automatic ones"
    );
    // By a picked point, with no object selected.
    a.scene.selected.clear();
    a.sel_points = vec![(first, 2)];
    typed(&mut a, "EditPtOn\n");
    assert!(last(&a).ends_with("EditPtOn: select curves first"));
    typed(&mut a, "PtOffSelected\n");
    assert_eq!(a.points_on, [c]);
    assert!(a.sel_points.is_empty() && a.edit_points.is_empty());
    a.scene.selected = vec![0, 1];
    typed(&mut a, "PtOffSelected\n");
    assert!(last(&a).ends_with("no points are on for the selected objects"));
    assert_eq!(a.points_on, [c]);
    // The automatic points of a selected curve.
    a.scene.selected = vec![1];
    a.sync();
    assert_eq!(a.shown_points(), [c, b]);
    typed(&mut a, "PtOffSelected\n");
    assert_eq!(a.shown_points(), [c]);
    assert_eq!(undos(&a), steps, "no Undo step");
}

#[cfg(feature = "exact")] // Solids need the OCCT kernel.
#[test]
fn points_off_selected_takes_solid_points_too() {
    let (mut a, id) = on();
    typed(&mut a, "Box\n20,0,0\n25,5,0\n5\n");
    a.scene.selected = vec![1];
    typed(&mut a, "SolidPtOn\n");
    assert_eq!(drawn(&a), 14, "{}", last(&a));
    typed(&mut a, "PtOffSelected\n");
    assert_eq!(a.points_on, [id]);
    assert_eq!(drawn(&a), 6);
    // A solid has no edit points.
    typed(&mut a, "EditPtOn\n");
    assert!(last(&a).ends_with("is not a curve"), "{}", last(&a));
    assert_eq!(a.points_on, [id]);
}

/// With nothing selected both ask for objects first.
#[test]
fn both_ask_for_objects() {
    let mut a = top();
    typed(&mut a, CURVE);
    typed(&mut a, "EditPtOn\n");
    assert_eq!(a.prompt(), "Select curves for edit point display:");
    let c = curve(&a, 0);
    let (x, y) = at(&a, places(&c)[2]);
    a.click(x, y);
    typed(&mut a, "\n");
    assert!(last(&a).ends_with("on for 1 curve"), "{}", last(&a));
    assert_eq!(drawn(&a), 6);
    a.scene.selected.clear();
    a.sync();
    typed(&mut a, "PtOffSelected\n");
    assert_eq!(a.prompt(), "Select objects to turn points off:");
    a.click(x, y);
    typed(&mut a, "\n");
    assert_eq!(drawn(&a), 0, "{}", last(&a));
}

/// Objects without edit points are skipped by name, and the curves beside them are not.
#[test]
fn what_has_no_edit_points_is_skipped_by_name() {
    let mut a = top();
    typed(&mut a, CURVE);
    typed(&mut a, "Point\n1,1,0\n");
    let broken = |knots: &[f64]| {
        Geometry::Curve(NurbsCurve {
            order: 4,
            knots: knots.to_vec(),
            cvs: (0..8)
                .flat_map(|k| [f64::from(k), f64::from(k % 3), 0.0, 1.0])
                .collect(),
            rational: false,
        })
    };
    // Knots past the open ends.
    let past: Vec<f64> = (0..10).map(f64::from).collect();
    a.history.add(&mut a.scene.doc, broken(&past)).unwrap();
    a.scene.rebuild();
    let steps = undos(&a);
    a.scene.selected = vec![0, 1, 2];
    typed(&mut a, "EditPtOn\n");
    assert!(said(&a, "is not a curve"));
    assert!(said(
        &a,
        "has no separate edit point for every control point"
    ));
    assert!(last(&a).ends_with("on for 1 curve"), "{}", last(&a));
    assert_eq!(a.points_on, [a.scene.doc.objects[0].id]);
    assert_eq!(undos(&a), steps);
}

/// Commands that work on control points themselves refuse edit points by name.
#[test]
fn control_point_commands_refuse_edit_points() {
    let (mut a, id) = on();
    let (before, steps) = (curve(&a, 0), undos(&a));
    for line in ["Weight", "MoveUVN", "SetPt", "RemoveControlPoint", "Delete"] {
        a.sel_points = vec![(id, 2)];
        typed(&mut a, &format!("{line}\n"));
        let l = last(&a);
        assert!(
            l.contains("shows its edit points, and this needs"),
            "{line}: {l}"
        );
        assert!(l.contains(line), "{line}: {l}");
        assert!(a.crv_tool.is_none(), "{line} ended");
        assert_eq!((curve(&a, 0), undos(&a)), (before.clone(), steps), "{line}");
        assert_eq!(a.sel_points, [(id, 2)]);
    }
    // Asked for a curve, RemoveControlPoint shows the control points it takes.
    a.sel_points.clear();
    a.scene.selected.clear();
    let name = a.scene.doc.objects[0].id_string();
    typed(&mut a, &format!("RemoveControlPoint\n{name}\n"));
    assert!(near(a.control_points(&id)[1], [2.0, 6.0, 0.0]));
}

#[test]
fn soft_transform_leaves_edit_points_alone() {
    let (mut a, id) = on();
    let was = a.control_points(&id);
    a.scene.selected.clear();
    typed(&mut a, "SoftTransform Enable=Yes Radius=50\n");
    a.sel_points = vec![(id, 2)];
    typed(&mut a, "Move\n0,0,0\n0,0,2\n");
    let mut want = was.clone();
    want[2][2] = 2.0;
    assert!(all_near(&places(&curve(&a, 0)), &want), "{}", last(&a));
    assert!(said(
        &a,
        "not applied to edit points; only the picked ones moved"
    ));
}

/// The objects of a cage follow its control points, so it has no edit points.
#[test]
fn a_cage_keeps_its_control_points() {
    let mut a = top();
    typed(&mut a, CURVE);
    let name = a.scene.doc.objects[0].id_string();
    typed(
        &mut a,
        &format!("CageEdit\n{name}\n\nLine\nw0,0,0\nw10,0,0\n\n\n"),
    );
    assert!(last(&a).starts_with("Created Cage1"), "{}", last(&a));
    let cage = a.scene.doc.objects[1].id;
    assert!(matches!(
        a.scene.doc.objects[1].geometry,
        Geometry::Curve(_)
    ));
    a.scene.selected = vec![1];
    let (shown, steps) = (a.control_points(&cage), undos(&a));
    typed(&mut a, "EditPtOn\n");
    assert!(
        last(&a).contains("is a cage, whose objects follow"),
        "{}",
        last(&a)
    );
    assert_eq!(a.control_points(&cage), shown);
    // A curve that became a cage while its edit points were on.
    a.edit_points.push(cage);
    a.sel_points = vec![(cage, 1)];
    let e = a.move_points(&crate::geom::translation([1.0, 0.0, 0.0]));
    assert!(
        e.as_ref()
            .is_err_and(|e| e.contains("is a cage; move its control points")),
        "{e:?}"
    );
    assert_eq!(undos(&a), steps);
}

/// Both are on the menu, enabled, and the menu runs them.
#[test]
fn both_are_on_the_curve_menu() {
    use narwhal_host_chrome::content::MenuRow;
    fn state(rows: &[MenuRow], want: &str) -> Option<bool> {
        rows.iter().find_map(|r| match r {
            MenuRow::Item {
                command: Some(c),
                enabled,
                ..
            } if c == want => Some(*enabled),
            MenuRow::Submenu { rows, .. } => state(rows, want),
            _ => None,
        })
    }
    let (mut a, _) = on();
    typed(&mut a, "PointsOff\n");
    a.width = 1280;
    a.enable_chrome().unwrap();
    a.resize(1280, 800);
    let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
    let curve = &menus.iter().find(|(n, _)| n == "Curve").unwrap().1;
    assert_eq!(state(curve, "editpton"), Some(true));
    assert_eq!(state(curve, "ptoffselected"), Some(true));
    a.run_chrome_command("editpton");
    assert_eq!(a.edit_points.len(), 1);
    a.run_chrome_command("ptoffselected");
    assert!(a.points_on.is_empty() && a.edit_points.is_empty());
}
