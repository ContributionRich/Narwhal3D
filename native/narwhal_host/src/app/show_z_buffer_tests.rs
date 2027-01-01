// SPDX-License-Identifier: GPL-3.0-or-later
//! ShowZBuffer (#1863): the depth picture of a pane.
use super::tests::{app, typed};
use super::App;
use crate::camera::Camera;
use crate::document::Geometry;
use crate::render::{self, Gpu, Mode, Renderer};
use crate::tess::P3;

fn graphics() -> Option<Gpu> {
    let graphics = Gpu::new(None, Gpu::instance());
    if graphics.is_err() {
        eprintln!("no GPU: skipped");
    }
    graphics.ok()
}

/// The boxes `(lo, hi)` as meshes, nothing selected.
fn with_boxes(boxes: &[(P3, P3)]) -> App {
    let mut a = app();
    for (lo, hi) in boxes {
        let vertices = (0..8)
            .map(|i| std::array::from_fn(|k| if i >> k & 1 == 0 { lo[k] } else { hi[k] }))
            .collect();
        let triangles = [
            [0, 3, 1],
            [0, 2, 3],
            [4, 5, 7],
            [4, 7, 6],
            [0, 1, 5],
            [0, 5, 4],
            [2, 7, 3],
            [2, 6, 7],
            [0, 6, 2],
            [0, 4, 6],
            [1, 3, 7],
            [1, 7, 5],
        ]
        .to_vec();
        let mesh = Geometry::Mesh {
            vertices,
            triangles,
        };
        a.history.add(&mut a.scene.doc, mesh).unwrap();
    }
    a.scene.rebuild();
    a.scene.selected.clear();
    a
}

/// Three boxes with their tops at 0, 5 and 15, apart in x.
fn steps() -> App {
    with_boxes(&[
        ([-9.0, -2.0, -1.0], [-5.0, 2.0, 0.0]),
        ([-2.0, -2.0, -1.0], [2.0, 2.0, 5.0]),
        ([5.0, -2.0, -1.0], [9.0, 2.0, 15.0]),
    ])
}

/// The active pane looks straight down on [`steps`].
fn look_down(a: &mut App, parallel: bool) {
    let k = a.scene.active;
    let old = a.scene.views[k].camera;
    let mut c = Camera::named("Top", old.width, old.height).unwrap();
    (c.x0, c.y0) = (old.x0, old.y0);
    c.zoom_extents([-10.0, -4.0, 0.0], [10.0, 4.0, 15.0]);
    c.parallel = parallel;
    c.distance = c.distance.max(40.0);
    a.scene.views[k].camera = c;
}

/// The active pane's picture: the colour where the world point `p` is seen.
fn seen(a: &App, graphics: &Gpu, p: P3) -> [u8; 3] {
    let k = a.scene.active;
    let c = a.scene.views[k].camera;
    let (w, _, px) = a.scene.capture(graphics, k).unwrap();
    let (x, y) = crate::snap::project(&c, p).unwrap();
    let i = ((y - c.y0) as usize * w as usize + (x - c.x0) as usize) * 4;
    [px[i], px[i + 1], px[i + 2]]
}

fn near(got: [u8; 3], want: f64) -> bool {
    got.iter().all(|v| (*v as f64 - want).abs() <= 1.5)
}

/// Acceptance: the nearer box is brighter; toggling off restores the normal picture.
#[test]
fn the_nearer_box_is_brighter_and_twice_restores_the_picture() {
    let Some(graphics) = graphics() else { return };
    let mut a = with_boxes(&[
        ([-6.0, -6.0, 0.0], [-3.0, -3.0, 3.0]),
        ([3.0, 3.0, 0.0], [6.0, 6.0, 3.0]),
    ]);
    let k = a.scene.active;
    let before = a.scene.capture(&graphics, k).unwrap();
    typed(&mut a, "ShowZBuffer\n");
    let e = a.scene.views[k].camera.eye();
    let away = |p: P3| (0..3).map(|i| (p[i] - e[i]).powi(2)).sum::<f64>();
    let tops = [[-4.0, -4.6, 3.0], [5.0, 4.4, 3.0]];
    let (near, far) = if away(tops[0]) < away(tops[1]) {
        (tops[0], tops[1])
    } else {
        (tops[1], tops[0])
    };
    let (near, far) = (seen(&a, &graphics, near), seen(&a, &graphics, far));
    assert!(near[0] > far[0] + 40, "nearer {near:?}, farther {far:?}");
    for c in [near, far] {
        assert!(c[0] == c[1] && c[1] == c[2], "not a grey: {c:?}");
    }
    typed(&mut a, "ShowZBuffer\n");
    assert!(
        a.scene.capture(&graphics, k).unwrap() == before,
        "twice is not the normal picture"
    );
}

/// White at the nearest, black at the farthest and where nothing is, and the grey falls
/// evenly with the distance, in a perspective and in a parallel view.
#[test]
fn the_grey_falls_evenly_with_the_distance() {
    let Some(graphics) = graphics() else { return };
    // The farthest point seen: a perspective view also sees the walls down to -1.
    for (parallel, floor) in [(false, -1.0), (true, 0.0)] {
        let mut a = steps();
        look_down(&mut a, parallel);
        typed(&mut a, "ShowZBuffer\n");
        for p in [[7.5, 0.6, 15.0], [0.5, 0.6, 5.0], [-7.5, 0.6, 0.0]] {
            let want = (p[2] - floor) / (15.0 - floor) * 255.0;
            let got = seen(&a, &graphics, p);
            assert!(
                near(got, want),
                "parallel {parallel}, {p:?}: {got:?}, not {want}"
            );
        }
        assert_eq!(seen(&a, &graphics, [3.0, 3.0, 0.0]), [0; 3], "empty");
    }
}

/// A parallel view stores its depths evenly: no bend, however deep the scene is.
#[test]
fn a_very_deep_parallel_view_stays_even() {
    let Some(graphics) = graphics() else { return };
    let mut a = with_boxes(&[
        ([-9.0, -2.0, -1.0], [-5.0, 2.0, 0.0]),
        ([-2.0, -2.0, -1.0], [2.0, 2.0, 10000.0]),
        ([5.0, -2.0, -1.0], [9.0, 2.0, 20000.0]),
    ]);
    look_down(&mut a, true);
    typed(&mut a, "ShowZBuffer\n");
    let got = seen(&a, &graphics, [0.5, 0.6, 10000.0]);
    assert!(near(got, 127.5), "halfway: {got:?}");
}

/// One distance only: white, not black or undefined. And an empty pane is black.
#[test]
fn a_single_distance_is_white_and_an_empty_pane_black() {
    let Some(graphics) = graphics() else { return };
    let mut a = with_boxes(&[([-50.0, -50.0, -1.0], [50.0, 50.0, 5.0])]);
    look_down(&mut a, true);
    typed(&mut a, "ShowZBuffer\n");
    let k = a.scene.active;
    let (_, _, px) = a.scene.capture(&graphics, k).unwrap();
    assert!(px.chunks_exact(4).all(|p| p == [255; 4]), "not all white");
    let mut a = app();
    typed(&mut a, "ShowZBuffer\n");
    let (_, _, px) = a.scene.capture(&graphics, k).unwrap();
    assert!(px.chunks_exact(4).all(|p| p == [0, 0, 0, 255]));
}

/// Every display mode has a depth picture; Wireframe's holds the edges only.
#[test]
fn each_display_mode_shows_its_own_depth() {
    let Some(graphics) = graphics() else { return };
    let mut a = steps();
    look_down(&mut a, true);
    typed(&mut a, "ShowZBuffer\n");
    let k = a.scene.active;
    for mode in [
        Mode::Shaded,
        Mode::Rendered,
        Mode::Ghosted,
        Mode::XRay,
        Mode::Technical,
        Mode::Pen,
        Mode::Artistic,
    ] {
        a.scene.views[k].mode = mode;
        let got = seen(&a, &graphics, [0.5, 0.6, 5.0]);
        assert!(near(got, 85.0), "{mode:?}: {got:?}");
    }
    a.scene.views[k].mode = Mode::Wireframe;
    let (_, _, px) = a.scene.capture(&graphics, k).unwrap();
    let lit = px.chunks_exact(4).filter(|p| p[0] > 0).count();
    assert!(lit > 0 && lit < px.len() / 4 / 10, "{lit} pixels");
}

/// A ball of radius 5: rings of 16 points every 15 degrees.
fn ball() -> App {
    let mut a = app();
    let mut vertices: Vec<P3> = vec![[0.0, 0.0, 5.0]];
    for ring in 1..12 {
        let down = (ring as f64 * 15.0).to_radians();
        for i in 0..16 {
            let round = (i as f64 * 22.5).to_radians();
            vertices.push([
                5.0 * down.sin() * round.cos(),
                5.0 * down.sin() * round.sin(),
                5.0 * down.cos(),
            ]);
        }
    }
    vertices.push([0.0, 0.0, -5.0]);
    let at = |ring: u32, i: u32| 1 + ring * 16 + i % 16;
    let mut triangles = Vec::new();
    for i in 0..16 {
        triangles.push([0, at(0, i), at(0, i + 1)]);
        for r in 0..10 {
            triangles.push([at(r, i), at(r + 1, i), at(r + 1, i + 1)]);
            triangles.push([at(r, i), at(r + 1, i + 1), at(r, i + 1)]);
        }
        triangles.push([at(10, i), 177, at(10, i + 1)]);
    }
    let mesh = Geometry::Mesh {
        vertices,
        triangles,
    };
    a.history.add(&mut a.scene.doc, mesh).unwrap();
    a.scene.rebuild();
    a
}

/// The outline of a selected round object is drawn in front of its faces; the depth
/// picture shows it where it is, so selecting changes nothing there.
#[test]
fn a_selected_outline_keeps_its_own_depth() {
    let Some(graphics) = graphics() else { return };
    let mut a = ball();
    look_down(&mut a, true);
    let k = a.scene.active;
    a.scene.views[k].mode = Mode::Shaded;
    let mut shot = |selected: Vec<u32>, depth: bool| {
        a.scene.selected = selected;
        a.scene.views[k].z_buffer = depth;
        a.scene.capture(&graphics, k).unwrap().2
    };
    let apart = |a: &[u8], b: &[u8]| (0..a.len()).filter(|&i| a[i].abs_diff(b[i]) > 20).count();
    assert!(
        apart(&shot(vec![], false), &shot(vec![0], false)) > 200,
        "the outline is not drawn"
    );
    let n = apart(&shot(vec![], true), &shot(vec![0], true));
    assert!(n < 30, "{n} values changed by selecting");
}

/// Each pane has its own range, and a pane's depth leaves the other panes' pixels alone,
/// in a whole draw and when only that pane is drawn again.
#[test]
fn the_other_panes_keep_their_pictures() {
    let Some(graphics) = graphics() else { return };
    let mut a = steps();
    a.scene.maximize(false);
    let [x, y, w, h] = a.scene.area;
    let (w, h) = ((x + w).ceil() as u32, (y + h).ceil() as u32);
    let mut renderer = Renderer::new(&graphics, render::viewport_format(&graphics));
    a.scene.upload(&graphics, &mut renderer);
    let t = render::Offscreen::new(&graphics, w, h);
    let whole = |a: &App| {
        a.scene
            .draw(&graphics, &renderer, &t.color_view, &t.depth_view);
        t.read(&graphics)
    };
    let cams: Vec<Camera> = a.scene.views.iter().map(|v| v.camera).collect();
    let pane = |px: &[u8], k: usize| -> Vec<u8> {
        let c = &cams[k];
        let (x0, y0) = (c.x0 as usize, c.y0 as usize);
        (y0..y0 + c.height as usize)
            .flat_map(|y| {
                let i = (y * w as usize + x0) * 4;
                px[i..i + c.width as usize * 4].to_vec()
            })
            .collect()
    };
    let plain = whole(&a);
    let mut alone = Vec::new();
    for k in 0..4 {
        // Drawn again alone over the plain picture, and drawn whole.
        whole(&a);
        let keys = (a.scene.pane_keys(), a.scene.draw_key(1, w, h));
        a.scene.views[k].z_buffer = true;
        let now = (a.scene.pane_keys(), a.scene.draw_key(1, w, h));
        for i in 0..4 {
            assert_eq!(keys.0[i] != now.0[i], i == k, "pane {i} after {k}");
        }
        assert_ne!(keys.1, now.1, "the frame is not drawn again");
        a.scene
            .redraw_panes(&graphics, &renderer, &t.color_view, &t.depth_view, &[k]);
        let again = t.read(&graphics);
        let px = whole(&a);
        assert!(again == px, "pane {k} drawn alone differs");
        for i in 0..4 {
            let same = pane(&px, i) == pane(&plain, i);
            assert_eq!(same, i != k, "pane {i} with the depth of {k}");
        }
        alone.push(pane(&px, k));
        a.scene.views[k].z_buffer = false;
    }
    for v in &mut a.scene.views {
        v.z_buffer = true;
    }
    let all = whole(&a);
    for (k, want) in alone.iter().enumerate() {
        assert!(&pane(&all, k) == want, "pane {k} with every depth on");
        // The same greys as in a picture of that pane only: its own range (the edges
        // may fall on other pixels).
        let (_, _, picture) = a.scene.capture(&graphics, k).unwrap();
        assert_eq!(picture.len(), want.len(), "pane {k}");
        let off = (0..want.len())
            .filter(|&i| want[i].abs_diff(picture[i]) > 3)
            .count();
        assert!(off < want.len() / 50, "pane {k}: {off} of {}", want.len());
    }
}

/// The command: the active pane only, told in the title and the history line, no Undo
/// step, the document and the display mode untouched.
#[test]
fn show_z_buffer_toggles_the_active_pane_only() {
    let mut a = steps();
    a.scene.maximize(false);
    let k = a.scene.active;
    let (doc, undo) = (a.scene.doc.clone(), a.history.next_step_name(false));
    let modes: Vec<Mode> = a.scene.views.iter().map(|v| v.mode).collect();
    let last = |a: &App| a.hud.cmd.transcript().last().unwrap().clone();
    let title = |a: &App| {
        let shown = a.scene.visible_views();
        let i = shown.iter().position(|&v| v == k).unwrap();
        a.hud.marks.views[i].1.clone()
    };
    typed(&mut a, "ShowZBuffer\n");
    for (i, v) in a.scene.views.iter().enumerate() {
        assert_eq!(v.z_buffer, i == k, "pane {i}");
    }
    assert!(last(&a).ends_with("depth picture on"), "{}", last(&a));
    assert!(title(&a).ends_with(" (Z-Buffer)"), "{}", title(&a));
    typed(&mut a, "ShowZBuffer\n");
    assert!(a.scene.views.iter().all(|v| !v.z_buffer));
    assert!(last(&a).ends_with("depth picture off"), "{}", last(&a));
    assert!(!title(&a).contains("Z-Buffer"), "{}", title(&a));
    let now: Vec<Mode> = a.scene.views.iter().map(|v| v.mode).collect();
    assert_eq!((now, a.scene.doc.clone()), (modes, doc));
    assert_eq!(a.history.next_step_name(false), undo, "an Undo step");
}

/// FlatShade (#1905) and ShadeSelected change the pane's pixels too, so the window has to
/// draw that pane again, and only that one, each time they are toggled.
#[test]
fn flat_shade_and_shade_selected_draw_their_pane_again() {
    for name in ["FlatShade", "ShadeSelected"] {
        let mut a = app();
        a.scene.maximize(false);
        let active = a.scene.active;
        let start = (a.scene.pane_keys(), a.scene.draw_key(1, 9, 9));
        typed(&mut a, &format!("{name}\n"));
        let keys = a.scene.pane_keys();
        for (i, k) in a.scene.visible_views().into_iter().enumerate() {
            assert_eq!(keys[i] != start.0[i], k == active, "{name}: pane {k}");
        }
        assert_ne!(a.scene.draw_key(1, 9, 9), start.1, "{name}: the frame");
        typed(&mut a, &format!("{name}\n"));
        let end = (a.scene.pane_keys(), a.scene.draw_key(1, 9, 9));
        assert!(end == start, "{name} twice is not the first picture");
    }
}

/// Run by the app, explained by the help, and on the View menu.
#[test]
fn show_z_buffer_is_on_the_view_menu() {
    use narwhal_host_chrome::content::MenuRow;
    assert!(super::HOST_RUN_COMMANDS.contains(&"ShowZBuffer"));
    assert!(crate::help_lines::help_line("ShowZBuffer").is_some());
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let rows = &menus.iter().find(|(title, _)| title == "View").unwrap().1;
    let rows = rows.iter().find_map(|r| match r {
        MenuRow::Submenu { label, rows, .. } if label == "Camera and Viewports" => Some(rows),
        _ => None,
    });
    let row = rows
        .expect("the popup")
        .iter()
        .find(|r| r.label() == "Show Z-Buffer");
    let Some(MenuRow::Item {
        command, enabled, ..
    }) = row
    else {
        panic!("no row");
    };
    assert_eq!((command.as_deref(), *enabled), (Some("showzbuffer"), true));
}
