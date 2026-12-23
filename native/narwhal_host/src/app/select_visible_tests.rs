// SPDX-License-Identifier: GPL-3.0-or-later
//! SelVisible (#1020): typed in the app, over plates in a Top view.
use super::tests::{four_views, typed};
use super::{App, Key};
use crate::document::{Geometry, Object};
use crate::render::Mode;

/// Plates `(x0, y0, x1, y1, z)` seen from above, in a view of 1280 x 800 pixels. The
/// view is parallel and 18 units wide at a distance of 25, so one unit is 71.11 pixels
/// and the world origin is at pixel (640, 400).
fn plates(rects: &[[f64; 5]]) -> App {
    let mut a = four_views();
    for (k, &[x0, y0, x1, y1, z]) in rects.iter().enumerate() {
        a.scene.doc.objects.push(Object {
            id: [k as u8 + 1; 16],
            color: [50, 50, 200, 255],
            geometry: Geometry::Mesh {
                vertices: vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
            },
        });
    }
    a.scene.rebuild();
    a.scene.active = 0;
    a.scene.views[0].mode = Mode::Shaded;
    let cam = &mut a.scene.views[0].camera;
    cam.target = [0.0; 3];
    cam.distance = 25.0;
    (cam.x0, cam.y0, cam.width, cam.height) = (0.0, 0.0, 1280.0, 800.0);
    a.sync();
    a
}

/// The window from (-8, -4) to (8, 4): 1138 x 570 pixels from pixel (71, 115), so one cell
/// of the 64 x 64 grid is 18 x 9 pixels.
const WINDOW: &str = "SelVisible\n-8,-4\n8,4\n";

fn selected(rects: &[[f64; 5]]) -> Vec<u32> {
    let mut a = plates(rects);
    typed(&mut a, WINDOW);
    a.scene.selected.clone()
}

const COVER: [f64; 5] = [-2.0, -2.0, 2.0, 2.0, 1.0];

#[test]
fn a_fully_hidden_object_is_not_selected() {
    let under = [-1.0, -1.0, 1.0, 1.0, 0.0];
    assert_eq!(selected(&[COVER, under]), [0]);
    // It is hidden by the plate, not by its place: above the plate it is selected too.
    let over = [-1.0, -1.0, 1.0, 1.0, 2.0];
    assert_eq!(selected(&[COVER, over]), [0, 1]);
}

#[test]
fn a_partly_visible_object_is_selected() {
    // The plate covers x = -2 to 2, so the middle of the object is
    // hidden and only its left end, x = -3.5 to -2, shows.
    assert_eq!(selected(&[COVER, [-3.5, -1.0, 2.0, 1.0, 0.0]]), [0, 1]);
}

#[test]
fn an_object_smaller_than_a_grid_cell_is_selected() {
    // Pixels 78..82 x 119..123. The nearest samples are at 71.5 and 89.5 across, 115.5
    // and 124.5 down, so the grid alone sees nothing here.
    let small = [-7.903, 3.8953, -7.847, 3.9515, 0.0];
    assert_eq!(selected(&[small]), [0]);
    // The same object under a plate stays out.
    assert_eq!(selected(&[small, [-8.5, 3.0, -7.0, 4.5, 1.0]]), [1]);
}

#[test]
fn only_visible_unlocked_surfaces_in_the_window_are_selected() {
    let mut a = plates(&[
        [-7.0, -1.0, -5.0, 1.0, 0.0],
        [-1.0, -1.0, 1.0, 1.0, 0.0],
        [5.0, -1.0, 7.0, 1.0, 0.0],
    ]);
    a.scene.doc.locked.insert(a.scene.doc.objects[1].id);
    // Touches the first two, of which one is locked; adds to what was selected.
    a.scene.selected = vec![2];
    typed(&mut a, "SelVisible\n0.5,0.5\n-6,-3\n");
    assert_eq!(a.scene.selected, [0, 2]);
    // A window that catches nothing leaves the selection alone.
    typed(&mut a, "SelVisible\n2,2\n3,3\n");
    assert_eq!(a.scene.selected, [0, 2]);
}

#[test]
fn nothing_is_hidden_in_wireframe() {
    let mut a = plates(&[COVER, [-1.0, -1.0, 1.0, 1.0, 0.0]]);
    a.scene.views[0].mode = Mode::Wireframe;
    a.sync();
    typed(&mut a, WINDOW);
    assert_eq!(a.scene.selected, [0, 1]);
}

#[test]
fn esc_at_either_corner_changes_nothing() {
    for typed_so_far in ["SelVisible\n", "SelVisible\n-8,-4\n"] {
        let mut a = plates(&[COVER]);
        typed(&mut a, typed_so_far);
        assert!(a.sel_rect_cmd.is_some());
        a.key(Key::Esc, 0, "");
        assert!(a.sel_rect_cmd.is_none());
        assert!(a.scene.selected.is_empty());
        assert_eq!(a.scene.doc.objects.len(), 1);
    }
}
