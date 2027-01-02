// SPDX-License-Identifier: GPL-3.0-or-later
//! NewViewport (#2018): one more viewport, split off the active one.
use super::tests::{four_views, last, typed};
use super::App;
use crate::render::Mode;
use crate::{camera, View};
use narwhal_host_chrome::content::MenuRow;

/// What a viewport shows, apart from its place on the screen.
fn shown(v: &View) -> (camera::Camera, Mode) {
    let mut c = v.camera;
    (c.x0, c.y0, c.width, c.height) = (0.0, 0.0, 1.0, 1.0);
    (c, v.mode)
}

fn titles(a: &App) -> Vec<String> {
    a.scene.views.iter().map(View::title).collect()
}

fn undos(a: &App) -> usize {
    a.history.authority.as_ref().unwrap().doc.undo_count()
}

/// The viewports fill the area and none lies over another.
fn cover(a: &App) {
    let r = &a.scene.rects;
    let area: f64 = r.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum();
    assert!((area - 1.0).abs() < 1e-12, "{r:?}");
    for (k, p) in r.iter().enumerate() {
        for q in &r[k + 1..] {
            let over = |i: usize| p[i + 2].min(q[i + 2]) - p[i].max(q[i]);
            assert!(over(0) < 1e-12 || over(1) < 1e-12, "{p:?} {q:?}");
        }
    }
}

/// Acceptance: four viewports become five that fill the area. The new one is active and
/// shows what its source shows; the others keep everything, and no Undo step is made.
#[test]
fn a_new_viewport_halves_the_active_one_and_copies_it() {
    let mut a = four_views();
    typed(&mut a, "Line\n0,0,0\n4,2,0\n");
    a.scene.active = 3;
    let source = &mut a.scene.views[3];
    source.camera.target = [2.0, 3.0, 4.0];
    source.camera.distance = 17.0;
    source.camera.orbit(20.0, 10.0);
    source.camera.parallel = false;
    source.camera.cplane = camera::CPLANE_FRONT;
    source.mode = Mode::Ghosted;
    let before: Vec<_> = a.scene.views.iter().map(shown).collect();
    let (rects, steps) = (a.scene.rects.clone(), undos(&a));
    typed(&mut a, "NewViewport\n");
    assert_eq!(
        (a.scene.views.len(), a.scene.active),
        (5, 4),
        "{}",
        last(&a)
    );
    cover(&a);
    assert_eq!(a.scene.rects[..3], rects[..3]);
    let after: Vec<_> = a.scene.views.iter().map(shown).collect();
    assert_eq!(after[..4], before[..]);
    assert_eq!(after[4], before[3], "a copy of its source");
    assert_eq!(a.scene.views[4].title(), "Perspective 2");
    assert_eq!(undos(&a), steps);
}

/// The longer side in pixels is halved, whatever share of the area it is; a square one is
/// split side by side.
#[test]
fn the_longer_side_is_the_one_split() {
    for (size, beside) in [
        ([900.0, 500.0], true),
        ([500.0, 900.0], false),
        ([600.0; 2], true),
    ] {
        let mut a = four_views();
        a.scene.active = 0;
        (a.scene.area[2], a.scene.area[3]) = (size[0], size[1]);
        a.scene.new_view().unwrap();
        let (old, new) = (a.scene.rects[0], a.scene.rects[4]);
        let want = if beside {
            ([0.0, 0.0, 0.25, 0.5], [0.25, 0.0, 0.5, 0.5])
        } else {
            ([0.0, 0.0, 0.5, 0.25], [0.0, 0.25, 0.5, 0.5])
        };
        assert_eq!((old, new), want, "{size:?}");
    }
}

/// Each new viewport has a title of its own, in its tab and as a typed name too. The
/// number stays when the view is set to another one, and a closed viewport's is used again.
#[test]
fn every_new_viewport_has_its_own_title() {
    let mut a = four_views();
    let top = titles(&a).iter().position(|t| t == "Top").unwrap();
    a.scene.active = top;
    typed(&mut a, "NewViewport\nNewViewport\n");
    assert_eq!(titles(&a)[4..], ["Top 2", "Top 3"]);
    let tabs: Vec<_> = a.hud.marks.tabs.iter().map(|t| t.0.as_str()).collect();
    assert_eq!(tabs.iter().filter(|t| t.starts_with("Top")).count(), 3);
    assert!(tabs.contains(&"Top 3"), "{tabs:?}");
    let drawn: Vec<_> = a.hud.marks.views.iter().map(|v| v.1.as_str()).collect();
    assert!(drawn.contains(&"Top 2"), "{drawn:?}");

    typed(&mut a, "SetView World Front\n");
    assert_eq!(
        (a.scene.views[5].name.as_str(), titles(&a)[5].as_str()),
        ("Front 3", "Front 3")
    );
    a.scene.views[5].camera.orbit(20.0, 10.0);
    assert_eq!(titles(&a)[5], "Custom 3", "the title says what is shown");
    a.sync();
    let tab = (a.hud.marks.tabs.iter().position(|t| t.0 == "Top 2")).unwrap();
    let r = a.hud.view_tab_boxes()[tab];
    a.tab_press((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    assert_eq!(a.scene.active, 4);
    assert_eq!(last(&a), "Activated the Top 2 viewport");
    typed(&mut a, "SetActiveViewport Custom 3\n");
    assert_eq!(a.scene.active, 5, "{}", last(&a));
    typed(&mut a, "SetActiveViewport Top 2\n");
    assert_eq!(a.scene.active, 4, "{}", last(&a));
    typed(&mut a, "CloseViewport\n");
    a.scene.active = top;
    typed(&mut a, "NewViewport\n");
    assert_eq!(titles(&a)[5], "Top 2");
}

/// A second Perspective viewport is one by role too: it keeps its title in its parallel look.
#[test]
fn a_second_perspective_keeps_its_title_in_parallel() {
    let mut a = four_views();
    a.scene.active = (titles(&a).iter().position(|t| t == "Perspective")).unwrap();
    typed(&mut a, "NewViewport\n");
    let new = &mut a.scene.views[4];
    assert!(new.is_perspective_pane(), "{}", new.name);
    new.camera.parallel = true;
    assert_eq!(new.title(), "Perspective 2");
    assert!(!a.scene.views[0].is_perspective_pane());
}

/// Acceptance: a viewport too small to split is refused by name, and nothing changes, not
/// even that it is maximized.
#[test]
fn a_viewport_too_small_is_refused_by_name() {
    let mut a = four_views();
    a.scene.active = 0;
    let mut n = 4;
    while n < 30 {
        typed(&mut a, "NewViewport\n");
        if a.scene.views.len() == n {
            break;
        }
        n += 1;
        cover(&a);
    }
    assert!(n > 5 && n < 30, "{n}");
    assert_eq!(last(&a), "NewViewport: the viewport is too small to split");
    a.scene.maximize(true);
    let (layout, steps) = (a.scene.layout_json(), undos(&a));
    typed(&mut a, "NewViewport\n");
    assert!(a.scene.maximized);
    assert_eq!((a.scene.layout_json(), undos(&a)), (layout, steps));
}

/// A maximized viewport goes back among the others, next to its new half.
#[test]
fn a_maximized_viewport_is_shown_with_its_new_half() {
    let mut a = four_views();
    a.scene.maximize(true);
    typed(&mut a, "NewViewport\n");
    assert!(!a.scene.maximized);
    assert_eq!(a.scene.visible_views().len(), 5);
    let wide: f64 = a
        .scene
        .views
        .iter()
        .map(|v| v.camera.width)
        .fold(0.0, f64::max);
    assert!(wide < 0.6 * a.scene.area[2], "{wide}");
}

/// Acceptance: save and reopen keeps the five viewports and their titles.
#[test]
fn five_viewports_are_saved_with_the_file() {
    let dir = std::env::temp_dir().join(format!("nw-new-viewport-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for ext in ["3dm", "narwhal"] {
        let mut a = four_views();
        typed(&mut a, "Line\n0,0,0\n4,2,0\nNewViewport\n");
        a.scene.views[4].camera.cplane = camera::CPLANE_RIGHT;
        a.scene.views[4].mode = Mode::Ghosted;
        let (layout, was) = (a.scene.layout_json(), titles(&a));
        let file = dir.join(format!("v.{ext}"));
        typed(&mut a, &format!("SaveAs {}\n", file.display()));
        assert!(file.is_file(), "{ext}: {}", last(&a));
        let mut b = four_views();
        typed(&mut b, &format!("Open {}\n", file.display()));
        assert_eq!(b.scene.layout_json(), layout, "{ext}: {}", last(&b));
        assert_eq!(titles(&b), was);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// The help line, the menu row and the toolbar button are there, and the button and the row
/// run it.
#[test]
fn the_menu_row_and_the_button_run_it() {
    fn row(rows: &[MenuRow]) -> Option<bool> {
        rows.iter().find_map(|r| match r {
            MenuRow::Submenu { rows, .. } => row(rows),
            MenuRow::Item {
                command, enabled, ..
            } if command.as_deref() == Some("newviewport") => Some(*enabled),
            _ => None,
        })
    }
    assert!(crate::app::HOST_RUN_COMMANDS.contains(&"NewViewport"));
    assert!(crate::help_lines::help_line("NewViewport").is_some());
    let mut a = four_views();
    a.enable_chrome().unwrap();
    let chrome = a.hud.chrome.as_ref().unwrap();
    let view = chrome.menus().iter().find(|(t, _)| t == "View").unwrap();
    assert_eq!(row(&view.1), Some(true));
    let buttons = chrome.toolbar_tabs().iter().flat_map(|(_, b)| b);
    let button = buttons
        .filter(|b| b.command.as_deref() == Some("newviewport"))
        .collect::<Vec<_>>();
    assert!(!button.is_empty() && button.iter().all(|b| b.available));
}
