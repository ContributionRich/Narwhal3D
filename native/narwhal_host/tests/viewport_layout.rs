// SPDX-License-Identifier: GPL-3.0-or-later
//! #1133 acceptance through the public headless App, without a window.
#![cfg(has_opennurbs)]
use narwhal_host::{
    app::App,
    camera,
    document::Document,
    render::{Gpu, Mode},
    Scene, VIEW_GAP, VIEW_GAP_AFTER,
};

fn app() -> App {
    App::new(
        Scene::new(Document::default(), 640.0, 400.0),
        Mode::Shaded,
        480,
    )
}
fn command(a: &mut App, s: &str) {
    a.type_text(&format!("{s}\n"));
}
fn state(a: &App, k: usize) -> camera::Camera {
    let mut c = a.scene.views[k].camera;
    // Compare the actual camera, independently of the layout serializer and pane size.
    (c.x0, c.y0, c.width, c.height) = (0.0, 0.0, 0.0, 0.0);
    c
}
fn cover(a: &App) {
    let rs = &a.scene.rects;
    let area: f64 = rs.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum();
    assert!((area - 1.0).abs() < 1e-12, "panes fill the area");
    for (k, r) in rs.iter().enumerate() {
        for q in &rs[k + 1..] {
            assert!(
                r[2].min(q[2]) <= r[0].max(q[0]) + 1e-12
                    || r[3].min(q[3]) <= r[1].max(q[1]) + 1e-12,
                "no overlap"
            );
        }
    }
}

#[test]
fn public_app_split_both_axes_close_and_isolate() {
    for (name, axis) in [("SplitViewportHorizontal", 1), ("SplitViewportVertical", 0)] {
        let mut a = app();
        a.scene.active = 0;
        a.scene.views[0].camera.target = [2.0, 3.0, 4.0];
        a.scene.views[0].camera.cplane = camera::CPLANE_FRONT;
        let before = state(&a, 0);
        let original = a.scene.rects[0];
        command(&mut a, name);
        assert_eq!(a.scene.views.len(), 5);
        assert_eq!(a.scene.active, 4);
        assert_eq!(
            state(&a, 4),
            before,
            "split copies the source camera/projection/CPlane"
        );
        assert_eq!(
            a.scene.rects[0][axis + 2],
            (original[axis] + original[axis + 2]) / 2.0
        );
        assert_eq!(a.scene.rects[4][axis], a.scene.rects[0][axis + 2]);
        cover(&a);
        let kept: Vec<_> = (0..4).map(|k| state(&a, k)).collect();
        a.scene.views[4].camera.orbit(27.0, 13.0);
        a.scene.views[4].camera.target = [9.0, 8.0, 7.0];
        a.scene.views[4].camera.parallel = false;
        a.scene.views[4].camera.cplane = camera::CPLANE_RIGHT;
        for (k, v) in kept.iter().enumerate() {
            assert_eq!(&state(&a, k), v);
        }
        command(&mut a, "CloseViewport");
        assert_eq!(a.scene.views.len(), 4);
        cover(&a);
        assert_eq!(a.scene.rects[0], original);
        for (k, v) in kept.iter().enumerate() {
            assert_eq!(&state(&a, k), v, "closing preserves surviving cameras");
        }
    }
}

#[test]
fn public_app_drag_save_reopen_and_maximize_restore() {
    for ext in ["3dm", "narwhal"] {
        let mut a = app();
        command(&mut a, "Line\n0,0,0\n4,2,0");
        assert_eq!(a.scene.doc.objects.len(), 1, "real exact curve fixture");
        let geometry = a.scene.doc.objects.clone();
        a.scene.active = 0;
        command(&mut a, "SplitViewportHorizontal");
        command(&mut a, "SplitViewportVertical");
        let y = a.scene.views[1].camera.y0 + 30.0;
        let x = a.scene.views[1].camera.x0 - VIEW_GAP_AFTER;
        let before = a.scene.rects.clone();
        a.press_with(x, y, false, false);
        a.cursor(x + 37.0, y);
        a.release(x + 37.0, y);
        assert!(
            (a.scene.rects[1][0] - before[1][0] - 37.0 / a.scene.area[2]).abs() < 1e-12,
            "actual pointer drag changes pane sizes"
        );
        cover(&a);
        // Distinct translated construction planes and camera targets must survive the file,
        // not just the default world planes or active pane.
        for (k, v) in a.scene.views.iter_mut().enumerate() {
            v.camera.target = [k as f64 + 1.0, 2.0, 3.0];
            v.camera.distance += k as f64;
            v.camera.cplane = if k % 2 == 0 {
                camera::CPLANE_FRONT
            } else {
                camera::CPLANE_RIGHT
            };
            v.camera.cplane[0] = [k as f64, 3.0, 5.0];
        }
        let layout = a.scene.layout_json();
        a.toggle_maximize();
        assert!(a.scene.maximized);
        assert_eq!(a.scene.visible_views(), vec![a.scene.active]);
        a.toggle_maximize();
        assert_eq!(a.scene.layout_json(), layout, "restore exactly");
        // Persist maximized as well as the underlying split/divider arrangement.
        a.toggle_maximize();
        let saved = a.scene.layout_json();
        let cameras: Vec<_> = (0..a.scene.views.len()).map(|k| state(&a, k)).collect();
        let dir = std::env::temp_dir().join(format!("nw-h1133-{}-{ext}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("layout.{ext}"));
        command(&mut a, &format!("SaveAs {}", path.display()));
        assert!(
            path.exists(),
            "SaveAs wrote the real document: {:?}",
            a.hud.cmd.transcript()
        );
        let mut reopened = app();
        command(&mut reopened, &format!("Open {}", path.display()));
        assert_eq!(
            reopened.scene.layout_json(),
            saved,
            "fresh App restores persisted layout"
        );
        assert_eq!(
            (0..reopened.scene.views.len())
                .map(|k| state(&reopened, k))
                .collect::<Vec<_>>(),
            cameras,
            "actual camera and CPlane values survive independently of serialization"
        );
        reopened.toggle_maximize();
        assert_eq!(reopened.scene.layout_json(), layout);
        assert_eq!(
            a.scene.doc.objects, geometry,
            "layout never changes document geometry"
        );
        assert_eq!(
            reopened.scene.doc.objects, geometry,
            "exact curve survives actual save/reopen"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn public_app_offscreen_split_drag_close_and_camera_pixels() {
    let mut a = app();
    command(&mut a, "Line\n-4,0,0\n4,0,0");
    assert_eq!(a.scene.doc.objects.len(), 1);
    let geometry = a.scene.doc.objects.clone();
    for v in &mut a.scene.views {
        v.camera.zoom_extents([-8.0; 3], [8.0; 3]);
    }
    let gpu = Gpu::new(None, Gpu::instance()).expect("offscreen GPU");
    let top = a.scene.capture(&gpu, 0).unwrap();
    assert!(
        top.2.chunks_exact(4).any(|p| p != &top.2[..4]),
        "nonblank fixture"
    );
    a.scene.active = 1;
    let other = a.scene.capture(&gpu, 1).unwrap();
    a.scene.views[1].camera.orbit(45.0, 20.0);
    assert_ne!(
        a.scene.capture(&gpu, 1).unwrap(),
        other,
        "changed camera affects its own pixels"
    );
    a.scene.views[1].camera.cplane = camera::CPLANE_RIGHT;
    assert_eq!(
        a.scene.capture(&gpu, 0).unwrap(),
        top,
        "other pane pixels unchanged"
    );
    a.scene.active = 0;
    for name in ["SplitViewportHorizontal", "SplitViewportVertical"] {
        command(&mut a, name);
        // Exercise the actual input dispatcher before comparing pixel dimensions.
        let x = a.scene.views[1].camera.x0 - VIEW_GAP_AFTER;
        let y = a.scene.views[1].camera.y0 + 30.0;
        let rects = a.scene.rects.clone();
        a.press_with(x, y, false, false);
        a.cursor(x + 8.0, y);
        a.release(x + 8.0, y);
        assert_ne!(a.scene.rects, rects);
        for (k, r) in a.scene.rects.iter().enumerate() {
            let (w, h, px) = a.scene.capture(&gpu, k).unwrap();
            let [_, _, aw, ah] = a.scene.area;
            // At a divider the pane after it gives up VIEW_GAP_AFTER, the one before
            // it the rest of VIEW_GAP.
            // Across a horizontal divider the halves swap (today splits in Blender's
            // y-up frame): the pane below gives up the smaller half, the one above the larger.
            let inset =
                |v: f64, after: bool, vertical: bool| match (v > 0.0 && v < 1.0, after != vertical)
                {
                    (false, _) => 0.0,
                    (true, true) => VIEW_GAP_AFTER,
                    (true, false) => VIEW_GAP - VIEW_GAP_AFTER,
                };
            let span = |a: f64, b: f64, n: f64, vertical: bool| {
                ((b * n - inset(b, false, vertical)) - (a * n + inset(a, true, vertical))).round()
                    as u32
            };
            assert_eq!(w, span(r[0], r[2], aw, false));
            assert_eq!(h, span(r[1], r[3], ah, true));
            assert_eq!(px.len(), (w * h * 4) as usize);
        }
    }
    let x = a.scene.views[1].camera.x0 - VIEW_GAP_AFTER;
    let y = a.scene.views[1].camera.y0 + 30.0;
    a.press_with(x, y, false, false);
    a.cursor(x - 16.0, y);
    a.release(x - 16.0, y);
    command(&mut a, "CloseViewport");
    command(&mut a, "CloseViewport");
    assert_eq!(
        a.scene.capture(&gpu, 0).unwrap(),
        top,
        "close restores original pane pixels and dimensions"
    );
    assert_eq!(a.scene.doc.objects, geometry);
}
