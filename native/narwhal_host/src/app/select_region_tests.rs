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
