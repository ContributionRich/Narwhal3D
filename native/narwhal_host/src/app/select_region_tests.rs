//! SPDX-License-Identifier: GPL-3.0-or-later
//! SelRectangular, SelCircular, SelFence and Lasso (#1729-#1732).
use super::*;
use crate::app::tests::{app, typed};

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn put(a: &mut App, g: Geometry) {
    a.history.add(&mut a.scene.doc, g).unwrap();
    a.scene.rebuild();
}

fn line(a: P3, b: P3) -> Geometry {
    Geometry::Curve(NurbsCurve {
        order: 2,
        knots: vec![0.0, 1.0],
        cvs: vec![a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0],
        rational: false,
    })
}

/// The Top view active, the document holding `objects`, nothing selected.
fn top(objects: Vec<Geometry>) -> App {
    let mut a = app();
    a.scene.active = a
        .scene
        .views
        .iter()
        .position(|v| v.name == "Top")
        .expect("a Top view");
    for g in objects {
        put(&mut a, g);
    }
    a.scene.selected.clear();
    a
}

/// What `text` selects, from nothing; the command has ended.
fn picks(a: &mut App, text: &str) -> Vec<u32> {
    a.scene.selected.clear();
    typed(a, &format!("{text}\n"));
    assert!(a.crv_tool.is_none(), "{text}: {}", last(a));
    a.scene.selected.clone()
}

fn three_lines() -> App {
    top(vec![
        line([2.0, 1.0, 0.0], [2.0, 9.0, 0.0]),
        line([5.0, 1.0, 0.0], [5.0, 9.0, 0.0]),
        line([8.0, 1.0, 0.0], [8.0, 9.0, 0.0]),
    ])
}

#[test]
fn sel_fence_selects_what_it_crosses() {
    let mut a = three_lines();
    assert_eq!(picks(&mut a, "SelFence\n1,5\n6,5\n"), vec![0, 1]);
    assert_eq!(last(&a), "2 objects added to selection.");
    // A bent fence reaching the third line.
    assert_eq!(picks(&mut a, "SelFence\n1,5\n3,5\n9,8\n"), vec![0, 1, 2]);
    // One point and Enter: nothing selected, nothing changed.
    assert!(picks(&mut a, "SelFence\n1,5\n").is_empty());
    assert!(last(&a).contains("needs two points"), "{}", last(&a));
}

#[test]
fn sel_circular_window_and_crossing() {
    let mut a = top(vec![
        Geometry::Point([5.0, 5.0, 0.0]),
        Geometry::Point([5.5, 5.0, 0.0]),
        Geometry::Point([9.0, 9.0, 0.0]),
        Geometry::Point([1.0, 9.0, 0.0]),
        line([4.0, 5.0, 0.0], [12.0, 5.0, 0.0]),
    ]);
    // A radius point, or a typed radius.
    assert_eq!(picks(&mut a, "SelCircular\n5,5\n6,5"), vec![0, 1]);
    assert_eq!(picks(&mut a, "SelCircular\n5,5\n1"), vec![0, 1]);
    assert_eq!(
        picks(&mut a, "SelCircular\nSelectionMode=Crossing\n5,5\n1"),
        vec![0, 1, 4]
    );
    a.scene.selected.clear();
    let ask = |a: &App| a.curve_tool_prompt().unwrap();
    typed(&mut a, "SelCircular\n");
    assert_eq!(
        ask(&a),
        "Center of selection circle ( SelectionMode=Window ):"
    );
    typed(&mut a, "5,5\n0\n");
    assert!(
        last(&a).contains("radius must be above zero"),
        "{}",
        last(&a)
    );
    assert!(a.crv_tool.is_some(), "a zero radius asks again");
    assert!(a.scene.selected.is_empty());
}

#[test]
fn sel_rectangular_window_or_crossing() {
    let mut a = top(vec![
        line([1.0, 1.0, 0.0], [3.0, 3.0, 0.0]),
        line([6.0, 1.0, 0.0], [8.0, 3.0, 0.0]),
    ]);
    assert_eq!(picks(&mut a, "SelRectangular\n0,0\n4,4"), vec![0]);
    assert_eq!(
        picks(&mut a, "SelRectangular\nSelectionMode=Crossing\n0,0\n7,4"),
        vec![0, 1]
    );
    assert!(picks(&mut a, "SelRectangular\n0,0\n7,2").is_empty());
    typed(&mut a, "SelRectangular\n0,0\n0,0\n");
    assert!(last(&a).contains("no area"), "{}", last(&a));
    assert!(a.crv_tool.is_some() && a.scene.selected.is_empty());
}

#[test]
fn lasso_closes_itself_and_needs_three_points() {
    let mut a = three_lines();
    // A loop round the middle line only.
    assert_eq!(picks(&mut a, "Lasso\n4,0\n6,0\n6,10\n4,10\n"), vec![1]);
    assert_eq!(
        picks(&mut a, "Lasso\nSelectionMode=Crossing\n1,5\n6,4\n6,6\n"),
        vec![0, 1]
    );
    assert!(picks(&mut a, "Lasso\n4,0\n6,0\n").is_empty());
    assert!(last(&a).contains("needs three points"), "{}", last(&a));
}

/// InvertWindow takes what lies completely outside; InvertCrossing what lies partly or
/// completely outside (help MEASURED, selection_commands).
#[test]
fn inverted_modes_select_what_lies_outside() {
    let mut a = top(vec![
        line([1.0, 1.0, 0.0], [3.0, 3.0, 0.0]),
        line([6.0, 1.0, 0.0], [8.0, 3.0, 0.0]),
        line([20.0, 1.0, 0.0], [22.0, 3.0, 0.0]),
    ]);
    // 0 inside, 1 crossing, 2 outside the rectangle 0,0 .. 7,4.
    assert_eq!(
        picks(
            &mut a,
            "SelRectangular\nSelectionMode=InvertWindow\n0,0\n7,4"
        ),
        vec![2]
    );
    assert_eq!(
        picks(
            &mut a,
            "SelRectangular\nSelectionMode=InvertCrossing\n0,0\n7,4"
        ),
        vec![1, 2]
    );
    assert_eq!(
        picks(
            &mut a,
            "Lasso\nSelectionMode=InvertWindow\n0,0\n7,0\n7,4\n0,4\n"
        ),
        vec![2]
    );
    assert_eq!(
        picks(&mut a, "SelCircular\nSelectionMode=InvertCrossing\n2,2\n2"),
        vec![1, 2]
    );
}

/// B38.7 (MEASURED selection_commands.htm#Lasso "Undo: Removes the last point of the
/// lasso path").
#[test]
fn lasso_undo_removes_the_last_point() {
    let mut a = three_lines();
    a.scene.selected.clear();
    typed(&mut a, "Lasso\n4,0\n6,0\n6,10\n");
    assert!(a.prompt().contains("Undo"), "{}", a.prompt());
    typed(&mut a, "4,10\nUndo\nUndo\n\n");
    assert!(last(&a).contains("needs three points"), "{}", last(&a));
    assert!(a.scene.selected.is_empty());
}

/// B38.20 (MEASURED selection_commands.htm#SelFence "Select an existing curve as the
/// selector"): the curve is the fence and is not selected itself.
#[test]
fn sel_fence_curve_uses_a_picked_curve() {
    let mut a = three_lines();
    // A bent fence 1,5 - 3,5 - 9,8 reaching the third line.
    put(
        &mut a,
        Geometry::Curve(NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0, 2.0],
            cvs: vec![1.0, 5.0, 0.0, 1.0, 3.0, 5.0, 0.0, 1.0, 9.0, 8.0, 0.0, 1.0],
            rational: false,
        }),
    );
    a.scene.selected.clear();
    typed(&mut a, "SelFence\nCurve\n");
    assert_eq!(a.prompt(), "Select a curve as the fence:");
    let cam = a.scene.views[a.scene.active].camera;
    let (x, y) = crate::snap::project(&cam, [1.5, 5.0, 0.0]).unwrap();
    a.click(x, y);
    assert!(a.crv_tool.is_none(), "{}", last(&a));
    assert_eq!(a.scene.selected, vec![0, 1, 2], "{}", last(&a));
    assert_eq!(last(&a), "3 objects added to selection.");
}

/// B38.7 SelectThroughObjects (MEASURED selection_commands.htm#SelRectangular): with No,
/// in a shaded view, a point under an opaque mesh is not taken; one beside it is; Yes
/// takes both, as before.
#[test]
fn sel_rectangular_select_through_objects() {
    let cover = Geometry::Mesh {
        vertices: vec![[0., 0., 5.], [10., 0., 5.], [10., 10., 5.], [0., 10., 5.]],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
    };
    let mut a = top(vec![
        cover,
        Geometry::Point([5.0, 5.0, 0.0]),
        Geometry::Point([15.0, 5.0, 0.0]),
    ]);
    a.set_mode(crate::render::Mode::Shaded);
    a.scene.rebuild();
    let rect = "4,4\n16,6";
    assert_eq!(
        picks(
            &mut a,
            &format!("SelRectangular\nSelectionMode=Crossing\n{rect}")
        ),
        vec![0, 1, 2]
    );
    typed(&mut a, "SelRectangular\n");
    assert!(
        a.prompt().contains("SelectThroughObjects=Yes"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "\n");
    assert_eq!(
        picks(
            &mut a,
            &format!("SelRectangular\nSelectionMode=Crossing\nSelectThroughObjects=No\n{rect}")
        ),
        vec![0, 2]
    );
    // A wireframe view hides nothing.
    a.set_mode(crate::render::Mode::Wireframe);
    assert_eq!(
        picks(
            &mut a,
            &format!("SelRectangular\nSelectionMode=Crossing\nSelectThroughObjects=No\n{rect}")
        ),
        vec![0, 1, 2]
    );
}

/// #1821: a 10 x 10 window around (30, 40) in Top: the point becomes the view centre and
/// the window fills the view's shorter side. Camera only; no Undo step, no selection.
#[test]
fn zoom_window_centres_and_fits_the_window() {
    let mut a = top(vec![line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0])]);
    let undos = a.history.authority.as_ref().map(|x| x.doc.undo_count());
    typed(&mut a, "ZoomWindow\n25,35,0\n35,45,0\n");
    assert!(a.crv_tool.is_none(), "{}", last(&a));
    let cam = a.scene.views[a.scene.active].camera;
    let at = |p: P3| crate::snap::project(&cam, p).unwrap();
    let centre = (cam.x0 + cam.width / 2.0, cam.y0 + cam.height / 2.0);
    let (cx, cy) = at([30.0, 40.0, 0.0]);
    assert!(
        (cx - centre.0).abs() < 1.5 && (cy - centre.1).abs() < 1.5,
        "{cx},{cy} {centre:?}"
    );
    let (x0, y0) = at([25.0, 35.0, 0.0]);
    let (x1, y1) = at([35.0, 45.0, 0.0]);
    let (w, h) = ((x1 - x0).abs(), (y1 - y0).abs());
    // The window's larger share of the view is now all of it.
    let fill = (w / cam.width).max(h / cam.height);
    assert!((fill - 1.0).abs() < 1e-6, "fill {fill}");
    assert!(a.scene.selected.is_empty());
    assert_eq!(
        a.history.authority.as_ref().map(|x| x.doc.undo_count()),
        undos
    );
}

/// Esc after the first corner leaves the camera as it was.
#[test]
fn zoom_window_esc_keeps_the_camera() {
    let mut a = top(Vec::new());
    let before = a.scene.views[a.scene.active].camera;
    typed(&mut a, "ZoomWindow\n25,35,0\n");
    assert!(a.crv_tool.is_some());
    a.curve_tool_escape();
    assert!(a.crv_tool.is_none());
    assert_eq!(a.scene.views[a.scene.active].camera, before);
}

/// The pixel where the active view draws `p`.
fn pixel(a: &App, p: P3) -> (f64, f64) {
    crate::snap::project(&a.scene.views[a.scene.active].camera, p).unwrap()
}

/// Presses at the first point, moves over the others and lets go at the last.
fn drag(a: &mut App, path: &[P3]) {
    let px: Vec<(f64, f64)> = path.iter().map(|&p| pixel(a, p)).collect();
    a.cursor(px[0].0, px[0].1);
    a.press_with(px[0].0, px[0].1, false, false);
    for &(x, y) in &px[1..] {
        a.cursor(x, y);
    }
    let &(x, y) = px.last().unwrap();
    a.release(x, y);
}

/// #95: what the stroke touches is added when the button goes up; no Undo step.
#[test]
fn sel_brush_selects_what_the_drag_touches() {
    let mut a = three_lines();
    let undos = |a: &App| a.history.authority.as_ref().map(|x| x.doc.undo_count());
    let before = undos(&a);
    a.scene.selected = vec![2];
    typed(&mut a, "SelBrush\n");
    assert_eq!(a.prompt(), "Drag over the objects to select ( Width=20 ):");
    let px = [[1.0, 5.0, 0.0], [3.0, 5.0, 0.0], [5.5, 6.0, 0.0]].map(|p| pixel(&a, p));
    a.press_with(px[0].0, px[0].1, false, false);
    a.cursor(px[1].0, px[1].1);
    a.cursor(px[2].0, px[2].1);
    assert_eq!(a.scene.selected, vec![2], "nothing before the release");
    a.release(px[2].0, px[2].1);
    assert!(a.crv_tool.is_none(), "{}", last(&a));
    assert_eq!(a.scene.selected, vec![0, 1, 2]);
    assert_eq!(last(&a), "2 objects added to selection.");
    assert_eq!(undos(&a), before);
    // Moving on afterwards selects nothing more.
    a.scene.selected.clear();
    a.cursor(px[0].0, px[0].1);
    a.release(px[0].0, px[0].1);
    assert!(a.scene.selected.is_empty());
}

/// The stroke is the path of the mouse, not its chord, and no object snap bends it.
#[test]
fn sel_brush_follows_the_path_without_snapping() {
    let mut a = top(vec![
        Geometry::Point([0.0, 0.0, 0.0]),
        Geometry::Point([10.0, 0.0, 0.0]),
        Geometry::Point([5.0, 0.0, 0.0]),
        Geometry::Point([5.0, 10.0, 0.0]),
    ]);
    typed(&mut a, "SelBrush\nWidth=4\n");
    drag(
        &mut a,
        &[
            [0.0, 0.0, 0.0],
            [0.0, 10.0, 0.0],
            [10.0, 10.0, 0.0],
            [10.0, 0.0, 0.0],
        ],
    );
    assert_eq!(a.scene.selected, vec![0, 1, 3], "{}", last(&a));
    // A press 6 pixels beside a point: object snaps would reach it, the brush does not.
    a.scene.selected.clear();
    typed(&mut a, "SelBrush\nWidth=4\n");
    let (x, y) = pixel(&a, [5.0, 0.0, 0.0]);
    a.osnap.set(narwhal_host_snaps::Mode::Point, true);
    if !a.hud.flag("osnap") {
        a.hud.toggle("osnap");
    }
    let snap = a.snapped(x + 6.0, y).unwrap().point;
    assert!(snap[0] == 5.0 && snap[1] == 0.0, "the snap is on: {snap:?}");
    a.press_with(x + 6.0, y, false, false);
    a.release(x + 6.0, y);
    assert!(a.crv_tool.is_none());
    assert!(a.scene.selected.is_empty(), "{}", last(&a));
}

/// A click takes what lies under the brush; `Width` decides how far it reaches.
#[test]
fn sel_brush_width_is_in_pixels() {
    let mut a = three_lines();
    let click = |a: &mut App, width: &str, off: f64| {
        a.scene.selected.clear();
        typed(a, &format!("SelBrush\n{width}"));
        let (x, y) = pixel(a, [5.0, 5.0, 0.0]);
        a.press_with(x + off, y, false, false);
        a.release(x + off, y);
        assert!(a.crv_tool.is_none(), "{}", last(a));
        a.scene.selected.clone()
    };
    assert_eq!(click(&mut a, "", 9.0), vec![1]);
    assert!(click(&mut a, "", 11.0).is_empty());
    assert_eq!(click(&mut a, "Width=30\n", 14.0), vec![1]);
    assert!(click(&mut a, "Width=30\n", 16.0).is_empty());
    // Asked for, then typed.
    assert!(click(&mut a, "Width\n6\n", 4.0).is_empty());
    assert_eq!(click(&mut a, "Width\n6\n", 2.0), vec![1]);
    // Enter keeps the width.
    assert_eq!(click(&mut a, "Width\n\n", 9.0), vec![1]);
    // Refused by name; the old width stays and the command goes on.
    for bad in ["0", "-5", "1001", "nan", "wide"] {
        typed(&mut a, &format!("SelBrush\nWidth={bad}\n"));
        assert!(last(&a).contains("from 1 to 1000 pixels"), "{}", last(&a));
        assert!(a.prompt().contains("Width=20"), "{}", a.prompt());
        a.curve_tool_escape();
    }
    typed(&mut a, "SelBrush\nWidth\n");
    assert_eq!(a.prompt(), "Brush width in pixels:");
    // Pressing the mouse instead of answering keeps the width and draws.
    let (x, y) = pixel(&a, [5.0, 5.0, 0.0]);
    a.press_with(x, y, false, false);
    assert!(a.prompt().contains("Width=20"), "{}", a.prompt());
}

/// Esc in the middle of a stroke, and the window losing the mouse, select nothing.
#[test]
fn sel_brush_esc_and_lost_focus_change_nothing() {
    let mut a = three_lines();
    a.scene.selected = vec![2];
    let (p, q) = (pixel(&a, [1.0, 5.0, 0.0]), pixel(&a, [6.0, 5.0, 0.0]));
    typed(&mut a, "SelBrush\n");
    a.press_with(p.0, p.1, false, false);
    a.cursor(q.0, q.1);
    a.curve_tool_escape();
    a.release(q.0, q.1);
    assert!(a.crv_tool.is_none());
    assert_eq!(a.scene.selected, vec![2]);
    typed(&mut a, "SelBrush\n");
    a.press_with(p.0, p.1, false, false);
    a.cursor(q.0, q.1);
    a.focus_lost();
    a.release(q.0, q.1);
    assert_eq!(a.scene.selected, vec![2]);
    assert!(a.crv_tool.is_some(), "the command goes on");
    assert!(a.prompt().starts_with("Drag over"), "{}", a.prompt());
    // The next stroke starts afresh: only the middle line.
    drag(&mut a, &[[4.5, 5.0, 0.0], [5.5, 5.0, 0.0]]);
    assert_eq!(a.scene.selected, vec![1, 2]);
}

/// Typed points are a stroke too; Enter ends it, and Enter at once selects nothing.
#[test]
fn sel_brush_takes_typed_points() {
    let mut a = three_lines();
    assert_eq!(picks(&mut a, "SelBrush\n1,5\n5,5\n"), vec![0, 1]);
    assert_eq!(picks(&mut a, "SelBrush\n8,5\n"), vec![2]);
    assert!(picks(&mut a, "SelBrush\n").is_empty());
    // A drag after a typed point is a stroke of its own.
    a.scene.selected.clear();
    typed(&mut a, "SelBrush\n1,5\n");
    drag(&mut a, &[[4.5, 5.0, 0.0], [5.5, 5.0, 0.0]]);
    assert_eq!(a.scene.selected, vec![1]);
}

/// Locked and hidden objects are left out, and a group comes whole.
#[test]
fn sel_brush_leaves_locked_and_hidden_out() {
    let mut a = three_lines();
    typed(&mut a, "SelNone\n");
    a.scene.selected = vec![0];
    typed(&mut a, "Lock\n");
    a.scene.selected = vec![1, 2];
    typed(&mut a, "Group\n");
    assert_eq!(picks(&mut a, "SelBrush\n1,5\n5,5\n"), vec![1, 2]);
    typed(&mut a, "Ungroup\n");
    a.scene.selected = vec![1];
    typed(&mut a, "Hide\n");
    let left = picks(&mut a, "SelBrush\n1,5\n9,5\n");
    assert_eq!(left.len(), 1, "{left:?}: {}", last(&a));
}

/// The stroke belongs to the viewport it starts in, which becomes the active one; past
/// its edge it runs along the edge.
#[test]
fn sel_brush_works_in_the_viewport_under_the_mouse() {
    let mut a = crate::app::tests::four_views();
    let front = a
        .scene
        .views
        .iter()
        .position(|v| v.name == "Front")
        .unwrap();
    assert_ne!(a.scene.active, front);
    // One object in Front's stroke, one that only lies there in Top.
    put(&mut a, line([1.0, 0.0, 2.0], [1.0, 0.0, 6.0]));
    put(&mut a, line([1.0, 4.0, -6.0], [1.0, 6.0, -6.0]));
    a.scene.selected.clear();
    typed(&mut a, "SelBrush\nWidth=4\n");
    let cam = a.scene.views[front].camera;
    let at = |p: P3| crate::snap::project(&cam, p).unwrap();
    let (p, q) = (at([0.0, 0.0, 4.0]), at([2.0, 0.0, 4.0]));
    a.press_with(p.0, p.1, false, false);
    a.cursor(q.0, q.1);
    a.release(q.0, q.1);
    assert_eq!(a.scene.active, front);
    assert_eq!(a.scene.selected, vec![0], "{}", last(&a));
    // Leaving through the side the other views are on: clamped to Front's edge.
    typed(&mut a, "SelBrush\n");
    a.press_with(p.0, p.1, false, false);
    a.cursor(cam.x0 - 500.0, p.1);
    a.cursor(cam.x0 + cam.width + 500.0, p.1);
    a.cursor(p.0, cam.y0 - 500.0);
    a.cursor(p.0, cam.y0 + cam.height + 500.0);
    let cam = a.scene.views[front].camera;
    for &q in &a.crv_tool.as_ref().unwrap().select_region.points {
        let (x, y) = crate::snap::project(&cam, q).unwrap();
        assert!(x >= cam.x0 - 1e-6 && x <= cam.x0 + cam.width + 1e-6, "{x}");
        assert!(y >= cam.y0 - 1e-6 && y <= cam.y0 + cam.height + 1e-6, "{y}");
    }
    a.curve_tool_escape();
}

/// The brush is drawn at its real size round the mouse, and the stroke with its sides.
#[test]
fn sel_brush_shows_the_brush_and_the_stroke() {
    let mut a = three_lines();
    typed(&mut a, "SelBrush\nWidth=40\n");
    let (x, y) = pixel(&a, [3.0, 5.0, 0.0]);
    a.cursor(x, y);
    let cam = a.scene.views[a.scene.active].camera;
    let away = |p: &P3, x: f64, y: f64| {
        let (px, py) = crate::snap::project(&cam, *p).unwrap();
        (px - x).hypot(py - y)
    };
    let w = a.curve_tool_wires(None);
    assert_eq!(w.len(), 1);
    assert!(w[0].iter().all(|p| (away(p, x, y) - 20.0).abs() < 1e-6));
    a.press_with(x, y, false, false);
    a.cursor(x + 60.0, y);
    let w = a.curve_tool_wires(None);
    assert_eq!(w.len(), 4, "the brush, two sides, the path");
    assert!(w[0]
        .iter()
        .all(|p| (away(p, x + 60.0, y) - 20.0).abs() < 1e-6));
    assert!((away(&w[1][0], x, y) - 20.0).abs() < 1e-6);
    assert!((away(&w[2][0], x, y) - 20.0).abs() < 1e-6);
    assert!(away(&w[1][0], x, y - 20.0).min(away(&w[2][0], x, y - 20.0)) < 1e-6);
    assert!(away(&w[3][1], x + 60.0, y) < 1e-6);
}

/// Both #95 commands: an enabled menu row, a toolbar button that runs, a help line.
#[test]
fn the_brush_and_viewport_selections_are_offered() {
    use narwhal_host_chrome::content::MenuRow;
    let mut a = app();
    a.enable_chrome().unwrap();
    for (name, label) in [
        ("SelBrush", "Select with Brush"),
        (
            "SelClippingPlaneInViewport",
            "Select Clipping Planes in Viewport",
        ),
    ] {
        let key = name.to_ascii_lowercase();
        // Edit > Select, not only the submenus made from the toolbars.
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        let edit = &menus.iter().find(|m| m.0 == "Edit").unwrap().1;
        let select = edit.iter().find_map(|r| match r {
            MenuRow::Submenu { label, rows, .. } if label == "Select" => Some(rows),
            _ => None,
        });
        assert!(
            select.unwrap().iter().any(|r| matches!(r,
                MenuRow::Item { label: l, command: Some(c), enabled: true, .. }
                    if l == label && *c == key)),
            "{name}: menu"
        );
        assert!(a.toolbar_label(&key).is_some(), "{name}: toolbar");
        assert!(crate::help_lines::help_line(name).is_some(), "{name}: help");
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&name), "{name}");
    }
    a.run_chrome_command("selbrush");
    assert!(a.prompt().starts_with("Drag over"), "{}", a.prompt());
}
