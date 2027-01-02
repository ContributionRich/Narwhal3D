// SPDX-License-Identifier: GPL-3.0-or-later
//! AddGuide and RemoveGuide (#91) through the app's own typed lines and mouse input.

use super::tests::{four_views, typed};
use super::App;
use crate::document::{Geometry, NurbsCurve};
use crate::snap;
use crate::tess::P3;
use narwhal_host_snaps::Mode;

/// Four views, Top active, only `modes` snapping and no grid snap.
fn views(modes: &[Mode]) -> App {
    let mut a = four_views();
    a.scene.active = 0;
    a.activate_at(at(&a, 0, [0.0; 3]).0, at(&a, 0, [0.0; 3]).1);
    for (flag, on) in [
        ("gumball", false),
        ("grid_snap", false),
        ("ortho", false),
        ("osnap", true),
    ] {
        if a.hud.flag(flag) != on {
            a.hud.toggle(flag);
        }
    }
    for m in Mode::ALL {
        a.osnap.set(m, modes.contains(&m));
    }
    a
}

fn at(a: &App, view: usize, p: P3) -> (f64, f64) {
    snap::project(&a.scene.views[view].camera, p).unwrap()
}

/// Moves to and clicks the pixel of `p` in `view`, `off` pixels lower.
fn click(a: &mut App, view: usize, p: P3, off: f64) {
    let (x, y) = at(a, view, p);
    a.cursor(x, y + off);
    a.click(x, y + off);
}

fn near(a: P3, b: P3, tol: f64) -> bool {
    (0..3).all(|i| (a[i] - b[i]).abs() < tol)
}

fn ends(a: &App, k: usize) -> [P3; 2] {
    match &a.scene.doc.objects[k].geometry {
        Geometry::Curve(NurbsCurve { cvs, .. }) => {
            let n = cvs.len();
            [
                [cvs[0], cvs[1], cvs[2]],
                [cvs[n - 4], cvs[n - 3], cvs[n - 2]],
            ]
        }
        g => panic!("not a curve: {g:?}"),
    }
}

fn last(a: &App) -> String {
    a.hud.cmd.transcript().last().cloned().unwrap_or_default()
}

fn state(a: &App) -> (u64, usize) {
    let d = &a.history.authority.as_ref().unwrap().doc;
    (d.revision(), d.undo_count())
}

/// Two guides placed by mouse in one run: along x at y = 2, and x = -3 along y.
fn placed(modes: &[Mode]) -> App {
    let mut a = views(modes);
    typed(&mut a, "AddGuide\n");
    assert_eq!(a.prompt(), "First point of the guide:");
    click(&mut a, 0, [1.0, 2.0, 0.0], 0.0);
    assert_eq!(a.prompt(), "Second point of the guide:");
    click(&mut a, 0, [4.0, 2.0, 0.0], 0.0);
    assert_eq!(
        a.prompt(),
        "First point of the next guide. Press Enter when done:"
    );
    click(&mut a, 0, [-3.0, -5.0, 0.0], 0.0);
    click(&mut a, 0, [-3.0, -2.0, 0.0], 0.0);
    typed(&mut a, "\n");
    assert!(a.crv_tool.is_none());
    assert_eq!(last(&a), "AddGuide: 2 guides added");
    a
}

#[test]
fn two_clicks_draw_an_endless_line_in_every_view() {
    let a = placed(&[]);
    assert_eq!(a.guides.lines.len(), 2);
    let g = a.guides.lines[0];
    assert!(near(g.origin(), [1.0, 2.0, 0.0], 1e-9), "{g:?}");
    assert!(near(g.direction(), [1.0, 0.0, 0.0], 1e-9), "{g:?}");
    // Top, Perspective, Front: both. Right sees the first end on, as a dot.
    assert_eq!(a.hud.marks.guides.len(), 8);
    let top = a.scene.views[0].camera;
    let ([p, q], picked) = a.hud.marks.guides[0];
    let y = at(&a, 0, [0.0, 2.0, 0.0]).1;
    assert!((p.1 - y).abs() < 1e-6 && (q.1 - y).abs() < 1e-6);
    assert!((p.0 - top.x0).abs() < 1e-6, "from side to side of the pane");
    assert!((q.0 - top.x0 - top.width).abs() < 1e-6);
    assert!(!picked);
    let ([p, q], _) = a.hud.marks.guides[6];
    assert_eq!(p, q, "end on in Right");
}

#[test]
fn guides_are_no_objects_and_no_undo_step() {
    let mut a = views(&[]);
    typed(&mut a, "Line\n0,0,0\n1,1,0\n");
    let before = state(&a);
    typed(&mut a, "AddGuide\n0,5,0\n1,5,0\n\n");
    assert_eq!(a.guides.lines.len(), 1);
    assert_eq!((state(&a), a.scene.doc.objects.len()), (before, 1));
    typed(&mut a, "SelAll\n");
    assert_eq!(a.scene.selected, [0]);
    a.scene.selected.clear();
    // A click on the guide selects nothing.
    click(&mut a, 0, [3.0, 5.0, 0.0], 0.0);
    assert!(a.scene.selected.is_empty());
    typed(&mut a, "Undo\n");
    assert_eq!((a.scene.doc.objects.len(), a.guides.lines.len()), (0, 1));
    typed(&mut a, "RemoveGuide\nAll\n");
    assert_eq!(last(&a), "RemoveGuide: 1 guide removed");
    assert!(a.guides.lines.is_empty() && a.hud.marks.guides.is_empty());
}

#[test]
fn a_line_snaps_to_guides_far_from_the_points_that_made_them() {
    let mut a = placed(&[Mode::Near, Mode::Int]);
    typed(&mut a, "Line\n");
    // Near: 4 px beside the first guide.
    click(&mut a, 0, [8.0, 2.0, 0.0], 4.0);
    // Int: 4 px beside where they cross.
    click(&mut a, 0, [-3.0, 2.0, 0.0], 4.0);
    let [p, q] = ends(&a, 0);
    assert!(near(p, [8.0, 2.0, 0.0], 1e-9), "{p:?}");
    assert!(near(q, [-3.0, 2.0, 0.0], 1e-9), "{q:?}");
    // The perspective view finds them, too.
    typed(&mut a, "Line\n");
    click(&mut a, 1, [6.0, 2.0, 0.0], 4.0);
    click(&mut a, 1, [-3.0, 2.0, 0.0], 4.0);
    let [p, q] = ends(&a, 1);
    assert!((p[1] - 2.0).abs() < 1e-9 && p[2].abs() < 1e-9, "{p:?}");
    assert!((p[0] - 6.0).abs() < 0.5, "{p:?}");
    assert!(near(q, [-3.0, 2.0, 0.0], 1e-9), "{q:?}");
}

#[test]
fn a_guide_meets_a_drawn_curve_and_the_cache_follows_the_guides() {
    let mut a = views(&[Mode::Int]);
    typed(&mut a, "Circle\n0,0,0\n5\n");
    typed(&mut a, "AddGuide\n-9,3,0\n-8,3,0\n\n");
    typed(&mut a, "Point\n");
    click(&mut a, 0, [4.0, 3.0, 0.0], 5.0);
    let point = |a: &App, k: usize| match a.scene.doc.objects[k].geometry {
        Geometry::Point(p) => p,
        ref g => panic!("{g:?}"),
    };
    assert!(
        near(point(&a, 1), [4.0, 3.0, 0.0], 1e-7),
        "{:?}",
        point(&a, 1)
    );
    // Without the guide the same click finds nothing.
    typed(&mut a, "RemoveGuide\nAll\n");
    typed(&mut a, "Point\n");
    click(&mut a, 0, [4.0, 3.0, 0.0], 5.0);
    assert!(!near(point(&a, 2), [4.0, 3.0, 0.0], 1e-3));
}

/// A guide is drawn over the model, so a shaded solid in front of it hides no snap.
#[test]
fn a_shaded_solid_over_a_guide_hides_no_snap() {
    let mut a = views(&[Mode::Near]);
    typed(
        &mut a,
        "MeshBox\nXCount=1\nYCount=1\nZCount=1\n-4,-4,2\n4,4,2\n3\n",
    );
    assert_eq!(a.scene.doc.objects.len(), 1);
    a.activate_at(at(&a, 1, [0.0; 3]).0, at(&a, 1, [0.0; 3]).1);
    typed(&mut a, "SetDisplayMode\nShaded\n");
    let over = at(&a, 1, [0.0, 1.0, 0.0]);
    let faces = a.occluder_at(over.0, over.1).expect("a shaded pane");
    let cam = a.scene.views[1].camera;
    assert!(!snap::snap_visible(
        &cam,
        Some(&faces),
        [0.0, 1.0, 0.0],
        None
    ));
    typed(&mut a, "AddGuide\n0,1,0\n1,1,0\n\n");
    typed(&mut a, "Point\n");
    click(&mut a, 1, [0.0, 1.0, 0.0], 4.0);
    match a.scene.doc.objects[1].geometry {
        Geometry::Point(p) => {
            assert!((p[1] - 1.0).abs() < 1e-9 && p[2].abs() < 1e-9, "{p:?}");
        }
        ref g => panic!("{g:?}"),
    }
}

#[test]
fn ortho_and_the_preview_start_at_the_first_point() {
    let mut a = views(&[]);
    a.hud.toggle("ortho");
    typed(&mut a, "AddGuide\n");
    click(&mut a, 0, [1.0, 1.0, 0.0], 0.0);
    let (x, y) = at(&a, 0, [6.0, 2.0, 0.0]);
    a.cursor(x, y);
    a.sync();
    let row = at(&a, 0, [1.0, 1.0, 0.0]).1;
    let top = a.scene.views[0].camera;
    assert!(
        a.hud.marks.preview.iter().any(|[p, q]| {
            (p.1 - row).abs() < 1e-6
                && (q.1 - row).abs() < 1e-6
                && ((q.0 - p.0).abs() - top.width).abs() < 1e-6
        }),
        "the guide to come, side to side: {:?}",
        a.hud.marks.preview
    );
    a.click(x, y);
    let g = a.guides.lines[0];
    assert!(near(g.direction(), [1.0, 0.0, 0.0], 1e-12), "{g:?}");
    // The next first point has no point to be square to.
    click(&mut a, 0, [-2.0, 5.0, 0.0], 0.0);
    assert!(near(a.guide_base().unwrap(), [-2.0, 5.0, 0.0], 1e-9));
}

#[test]
fn clicked_guides_are_removed_on_enter_and_kept_on_escape() {
    let mut a = placed(&[]);
    typed(&mut a, "AddGuide\n0,-6,0\n1,-6,0\n\n");
    typed(&mut a, "RemoveGuide\n");
    assert_eq!(a.prompt(), "Select guides to remove ( All ):");
    click(&mut a, 0, [7.0, 2.0, 0.0], 3.0);
    assert!(
        a.hud.marks.guides[0].1 && !a.hud.marks.guides[1].1,
        "drawn as taken"
    );
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    assert!(a.crv_tool.is_none());
    assert_eq!(a.guides.lines.len(), 3, "Esc removes none");
    assert!(a.hud.marks.guides.iter().all(|g| !g.1));
    typed(&mut a, "RemoveGuide\n");
    click(&mut a, 0, [7.0, 2.0, 0.0], 3.0);
    click(&mut a, 0, [-3.0, 7.0, 0.0], 0.0);
    // A second click gives one back; a click beside them all says so.
    click(&mut a, 0, [-3.0, 7.0, 0.0], 0.0);
    click(&mut a, 0, [5.0, 5.0, 0.0], 0.0);
    assert_eq!(last(&a), "RemoveGuide: no guide there");
    // Where two are in reach, the nearer one.
    let taken = |a: &App| -> Vec<bool> { a.hud.marks.guides[..3].iter().map(|g| g.1).collect() };
    click(&mut a, 0, [-3.0, 2.5, 0.0], 0.0);
    assert_eq!(taken(&a), [true, true, false]);
    click(&mut a, 0, [-3.0, 2.5, 0.0], 0.0);
    assert_eq!(taken(&a), [true, false, false]);
    // In another view, too.
    click(&mut a, 1, [2.0, -6.0, 0.0], 0.0);
    typed(&mut a, "\n");
    assert_eq!(last(&a), "RemoveGuide: 2 guides removed");
    assert_eq!(a.guides.lines.len(), 1);
    assert!(near(a.guides.lines[0].direction(), [0.0, 1.0, 0.0], 1e-9));
}

#[test]
fn refusals_say_why() {
    let mut a = views(&[]);
    typed(&mut a, "RemoveGuide\n");
    assert_eq!(last(&a), "RemoveGuide: there are no guides to remove");
    assert!(a.crv_tool.is_none());
    typed(&mut a, "AddGuide\n1,2,3\n1,2,3\n");
    assert_eq!(
        last(&a),
        "AddGuide: both points are in the same place; no guide added"
    );
    assert_eq!(a.prompt(), "Second point of the guide:", "asked again");
    typed(&mut a, "abc\n");
    assert_eq!(last(&a), "Unknown answer \"abc\"");
    typed(&mut a, "2,2,3\n");
    assert_eq!(a.guides.lines.len(), 1);
    // Esc keeps the guides placed, not the lone first point.
    typed(&mut a, "5,5,0\n");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    assert_eq!(last(&a), "AddGuide: 1 guide added");
    assert_eq!(a.guides.lines.len(), 1);
    typed(&mut a, "AddGuide\n");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    assert_eq!(last(&a), "AddGuide cancelled");
    typed(&mut a, "RemoveGuide\n\n");
    assert_eq!(last(&a), "RemoveGuide: no guide selected; nothing removed");
    typed(&mut a, "RemoveGuide\nNone\n");
    assert_eq!(last(&a), "Unknown answer \"None\"");
    assert_eq!(a.guides.lines.len(), 1);
}

#[test]
fn a_new_document_has_none_of_them() {
    let mut a = placed(&[]);
    typed(&mut a, "New\n");
    assert!(a.guides.lines.is_empty(), "{:?}", a.hud.cmd.transcript());
    assert!(a.hud.marks.guides.is_empty());
}

/// The drawn pixels: a guide in the accent colour, one picked for removal as selected.
#[test]
fn guides_are_painted_and_a_picked_one_in_the_selection_colour() {
    let mut a = placed(&[]);
    typed(&mut a, "RemoveGuide\n");
    click(&mut a, 0, [-3.0, 7.0, 0.0], 0.0);
    a.cursor(1.0, 1.0);
    let dev = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
    let mut overlay = crate::ui::Overlay::new(&dev, crate::render::UI_FORMAT).unwrap();
    let (w, h) = (a.width, a.height);
    let t = crate::render::Offscreen::new(&dev, w, h);
    overlay.paint(&dev, &mut a.hud, &t.ui_view, w, h).unwrap();
    let px = t.read(&dev);
    // The fullest pixel within 2 of `(x, y)`, its colour without the line's smoothing.
    let colour = |(x, y): (f64, f64)| -> [f64; 3] {
        let k = (-2i32..=2)
            .flat_map(|i| (-2i32..=2).map(move |j| (i, j)))
            .map(|(i, j)| (((y as i32 + j) as u32 * w + (x as i32 + i) as u32) * 4) as usize)
            .max_by_key(|k| px[k + 3])
            .unwrap();
        assert!(px[k + 3] > 100, "nothing painted at ({x}, {y})");
        [0, 1, 2].map(|i| f64::from(px[k + i]) / f64::from(px[k + 3]))
    };
    let (accent, selected) = (
        crate::ui::token("ACCENT"),
        crate::render::SELECTED.map(f64::from),
    );
    for (view, p, c) in [
        (0, [6.0, 2.0, 0.0], accent),
        (0, [-3.0, -6.0, 0.0], selected),
        (2, [6.0, 0.0, 0.0], accent),
        (3, [0.0, -6.0, 0.0], selected),
        // End on: a dot, here on the other guide's line.
        (3, [0.0, 2.0, 0.0], accent),
        (2, [-3.0, 0.0, 0.0], selected),
    ] {
        let got = colour(at(&a, view, p));
        assert!(
            (0..3).all(|i| (got[i] - c[i]).abs() < 0.1),
            "view {view} {p:?}: {got:?}"
        );
    }
}

/// Both are on the menu, enabled, and the menu runs them.
#[test]
fn both_are_on_the_view_menu() {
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
    let mut a = placed(&[]);
    a.width = 1280;
    a.enable_chrome().unwrap();
    a.resize(1280, 800);
    let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
    let view = &menus.iter().find(|(n, _)| n == "View").unwrap().1;
    assert_eq!(state(view, "addguide"), Some(true));
    assert_eq!(state(view, "removeguide"), Some(true));
    a.run_chrome_command("addguide");
    assert_eq!(a.prompt(), "First point of the guide:");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    a.run_chrome_command("removeguide");
    assert_eq!(a.prompt(), "Select guides to remove ( All ):");
}
