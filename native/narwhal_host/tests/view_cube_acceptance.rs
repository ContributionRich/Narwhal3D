// SPDX-License-Identifier: GPL-3.0-or-later
//! Public App input and painter-consumer witnesses; no window or Python host.
use narwhal_host::{
    app::App,
    camera::{self},
    document::Document,
    render::Mode,
    ui::Overlay,
    Scene,
};
use narwhal_host_chrome::{content::MenuRow, Target};
use narwhal_ui_paint_wgpu::{decode_v4, PaintOp};

fn app(chrome: bool) -> App {
    let mut a = App::new(
        Scene::new(Document::default(), 1000.0, 700.0),
        Mode::Shaded,
        800,
    );
    a.width = 1280;
    if chrome {
        a.enable_chrome().unwrap();
    }
    a.resize(1280, 800);
    encode(&mut a);
    a
}
fn encode(a: &mut App) -> Vec<u8> {
    a.hud
        .encode(a.width, a.height, &mut |s, _| s.len() as f64 * 7.0)
        .unwrap()
}
fn toggle(a: &mut App) {
    a.type_text("ViewCube\n");
    encode(a);
}
fn center(a: &App, pane: usize) -> [f64; 2] {
    let c = &a.hud.view_cubes.iter().find(|(k, _)| *k == pane).unwrap().1;
    [
        c.box_[0] + c.box_[2] / 2.0,
        a.height as f64 - c.box_[1] - c.box_[2] / 2.0,
    ]
}
fn close(a: [f64; 3], b: [f64; 3]) {
    for k in 0..3 {
        assert!((a[k] - b[k]).abs() < 1e-10, "{a:?} != {b:?}");
    }
}
fn menu_click(a: &mut App, target: Target) {
    let r = a
        .hud
        .chrome
        .as_ref()
        .unwrap()
        .frame()
        .rect_of(&target)
        .expect("drawn menu target");
    a.click((r[0] + r[2]) / 2.0, a.height as f64 - (r[1] + r[3]) / 2.0);
    encode(a);
}
#[test]
fn native_view_options_menu_toggles_draw_and_hit_off_by_default() {
    let mut a = app(true);
    assert!(!a.hud.view_cube_enabled);
    assert!(a
        .hud
        .view_cubes
        .iter()
        .all(|(_, c)| c.list().unwrap().ops.is_empty()));
    let [x, y] = center(&a, 0);
    assert!(a.hud.view_cubes[0].1.hit(x, y).is_none());
    let chrome = a.hud.chrome.as_ref().unwrap();
    let menu = chrome
        .menus()
        .iter()
        .position(|(t, _)| t == "View")
        .unwrap();
    let rows = &chrome.menus()[menu].1;
    let row = rows
        .iter()
        .position(|r| matches!(r,MenuRow::Submenu{label,..} if label=="View options"))
        .unwrap();
    menu_click(&mut a, Target::MenuTitle(menu));
    menu_click(&mut a, Target::MenuRow(vec![menu, row]));
    menu_click(&mut a, Target::MenuRow(vec![menu, row, 0]));
    assert!(a.hud.view_cube_enabled);
    assert!(a.hud.view_cubes[0].1.hit(x, y).is_some());
    assert!(!a.hud.view_cubes[0].1.list().unwrap().ops.is_empty());
    menu_click(&mut a, Target::MenuTitle(menu));
    menu_click(&mut a, Target::MenuRow(vec![menu, row]));
    menu_click(&mut a, Target::MenuRow(vec![menu, row, 0]));
    assert!(!a.hud.view_cube_enabled);
    assert!(a
        .hud
        .view_cubes
        .iter()
        .all(|(_, c)| c.list().unwrap().ops.is_empty() && c.hit(x, y).is_none()));
    // A second App has an independent off option even while another is on.
    toggle(&mut a);
    assert!(app(false)
        .hud
        .view_cubes
        .iter()
        .all(|(_, c)| c.list().unwrap().ops.is_empty()));
}
#[test]
fn draw_bytes_reach_the_painter_unmodified_with_hover_and_camera_orientation() {
    let mut a = app(false);
    toggle(&mut a);
    let [x, y] = center(&a, 0);
    let before = a.hud.view_cubes[0].1.bytes().unwrap();
    a.cursor(x, y);
    let c = &a.hud.view_cubes[0].1;
    assert_eq!(c.hover, [narwhal_ui_core::view_cube::FACE_TOP, 1, 1]);
    assert_ne!(before, c.bytes().unwrap());
    let cube_ops: Vec<_> = a
        .hud
        .view_cubes
        .iter()
        .flat_map(|(_, c)| c.list().unwrap().ops)
        .collect();
    assert!(cube_ops
        .iter()
        .any(|o| matches!(o,PaintOp::Text{text,..} if text=="TOP")));
    assert!(cube_ops.iter().any(|o| matches!(o, PaintOp::Tris { .. })));
    let bytes = encode(&mut a);
    let base = decode_v4(&bytes).unwrap();
    let list = Overlay::compose(&a.hud, &bytes).unwrap();
    assert_eq!(list.ops.len(), cube_ops.len() + base.ops.len());
    assert_eq!(list.ops[..cube_ops.len()], cube_ops);
    assert_eq!(list.ops[cube_ops.len()..], base.ops);
    a.scene.views[0].camera.orbit(44.0, 26.0);
    a.sync();
    assert_eq!(
        a.hud.view_cubes[0].1.rotation,
        a.scene.views[0].camera.rotation
    );
    assert_ne!(before, a.hud.view_cubes[0].1.bytes().unwrap());
}
#[test]
fn face_centres_route_all_six_axis_views_and_the_grid_without_moving_the_frame() {
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let cases = [
        ([1., 0., 0., 0.], [0., 0., 1.], "TOP"),
        ([0., 1., 0., 0.], [0., 0., -1.], "BOTTOM"),
        ([h, h, 0., 0.], [0., -1., 0.], "FRONT"),
        ([h, -h, 0., 0.], [0., 1., 0.], "BACK"),
        ([0.5, 0.5, 0.5, 0.5], [1., 0., 0.], "RIGHT"),
        ([0.5, 0.5, -0.5, -0.5], [-1., 0., 0.], "LEFT"),
    ];
    for (rotation, normal, name) in cases {
        let mut a = app(false);
        toggle(&mut a);
        let old: Vec<_> = a.scene.views.iter().skip(1).map(|v| v.camera).collect();
        let cam = &mut a.scene.views[0].camera;
        cam.rotation = rotation;
        cam.parallel = false;
        cam.target = [3., 4., 5.];
        cam.distance = 42.;
        cam.cplane = camera::CPLANE_RIGHT;
        a.sync();
        let [x, y] = center(&a, 0);
        let c = a.press_with(x, y, false, false);
        a.release(x, y);
        let cam = a.scene.camera();
        assert!(c.redraw && c.upload && !c.geometry);
        assert!(cam.parallel);
        assert_eq!(cam.target, [3., 4., 5.]);
        assert_eq!(cam.distance, 42.);
        close(camera::rotate(cam.rotation, [0., 0., 1.]), normal);
        close(cam.cplane[3], normal);
        close(cam.cplane[1], camera::rotate(cam.rotation, [1., 0., 0.]));
        close(cam.cplane[2], camera::rotate(cam.rotation, [0., 1., 0.]));
        assert_eq!(a.scene.views[0].name, name);
        assert_eq!(
            old,
            a.scene
                .views
                .iter()
                .skip(1)
                .map(|v| v.camera)
                .collect::<Vec<_>>()
        );
        assert!(a.scene.doc.objects.is_empty() && a.scene.selected.is_empty());
    }
}
#[test]
fn edge_and_corner_clicks_take_combined_quaternion_without_resetting_cplane_or_projection() {
    for (dy, normal) in [(0_f64, [-1_f64, 0., 1.]), (12., [-1., -1., 1.])] {
        let mut a = app(false);
        toggle(&mut a);
        let cam = &mut a.scene.views[0].camera;
        cam.rotation = [1., 0., 0., 0.];
        cam.parallel = false;
        cam.cplane = camera::CPLANE_RIGHT;
        cam.target = [2., 3., 4.];
        cam.distance = 17.;
        a.sync();
        let [x, y] = center(&a, 0);
        a.cursor(x - 12., y + dy);
        let hit = a.hud.view_cubes[0].1.hit(x - 12., y + dy).unwrap();
        assert_eq!(hit.axis, 0);
        a.click(x - 12., y + dy);
        let cam = a.scene.camera();
        assert_eq!(cam.rotation, hit.quat);
        let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        close(
            camera::rotate(cam.rotation, [0., 0., 1.]),
            normal.map(|v| v / length),
        );
        assert_eq!(cam.cplane, camera::CPLANE_RIGHT);
        assert!(!cam.parallel);
        assert_eq!(cam.target, [2., 3., 4.]);
        assert_eq!(cam.distance, 17.);
    }
}
#[test]
fn panes_resize_and_pending_command_input_are_not_confused_with_cube_clicks() {
    let mut a = app(false);
    toggle(&mut a);
    for pane in 0..4 {
        let cam = a.scene.views[pane].camera;
        let [x, y] = center(&a, pane);
        assert!(cam.contains(x, y));
        a.press_with(x, y, false, false);
        a.release(x, y);
        assert_eq!(a.scene.active, pane);
        assert!(a.scene.doc.objects.is_empty());
    }
    let before = center(&a, 3);
    a.resize(1500, 900);
    let after = center(&a, 3);
    assert_ne!(before, after);
    a.type_text("Line\n");
    let prompt = a.prompt();
    a.click(after[0], after[1]);
    assert_eq!(a.prompt(), prompt);
    assert!(a.scene.doc.objects.is_empty());
    a.type_text("0,0,0\n2,0,0\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
}
#[test]
fn a_popup_above_the_cube_keeps_input_priority() {
    let mut a = app(false);
    toggle(&mut a);
    let [x, y] = center(&a, 0);
    let before = a.scene.views[0].camera;
    a.hud.choose_popup = Some(([x - 10., y - 10.], vec!["Choose object".into()]));
    encode(&mut a);
    a.click(x, y);
    assert_eq!(a.scene.views[0].camera, before);
    assert!(a.hud.choose_popup.is_none());
}
#[test]
fn offscreen_native_painter_changes_pixels_only_in_the_cube_boxes() {
    use narwhal_host::render::{Gpu, Offscreen, Renderer};
    let mut a = app(false);
    let gpu = Gpu::new(None, Gpu::instance()).expect("headless GPU adapter");
    let target = Offscreen::new(&gpu, a.width, a.height);
    let mut renderer = Renderer::new(&gpu, narwhal_host::render::viewport_format(&gpu));
    a.scene.upload(&gpu, &mut renderer);
    let mut overlay = Overlay::new(&gpu, narwhal_host::render::UI_FORMAT).unwrap();
    let paint = |a: &mut App, overlay: &mut Overlay| {
        a.scene
            .draw(&gpu, &renderer, &target.color_view, &target.depth_view);
        overlay
            .paint(&gpu, &mut a.hud, &target.ui_view, a.width, a.height)
            .unwrap();
        target.read(&gpu)
    };
    let off = paint(&mut a, &mut overlay);
    toggle(&mut a);
    let on = paint(&mut a, &mut overlay);
    for (pane, cube) in &a.hud.view_cubes {
        let cam = a.scene.views[*pane].camera;
        let mut changed = 0;
        for y in cam.y0 as usize..(cam.y0 + cam.height) as usize {
            for x in cam.x0 as usize..(cam.x0 + cam.width) as usize {
                let i = (y * a.width as usize + x) * 4;
                if off[i..i + 4] != on[i..i + 4] {
                    let ly = a.height as f64 - y as f64;
                    assert!(
                        x as f64 >= cube.box_[0] - 1.
                            && x as f64 <= cube.box_[0] + cube.box_[2] + 1.
                            && ly >= cube.box_[1] - 1.
                            && ly <= cube.box_[1] + cube.box_[2] + 1.,
                        "pixel {x},{y} outside cube"
                    );
                    changed += 1;
                }
            }
        }
        assert!(changed > 100, "pane {pane}: only {changed} painted pixels");
    }
    toggle(&mut a);
    let restored = paint(&mut a, &mut overlay);
    for cam in a.scene.views.iter().map(|v| v.camera) {
        for y in cam.y0 as usize..(cam.y0 + cam.height) as usize {
            let lo = (y * a.width as usize + cam.x0 as usize) * 4;
            let hi = lo + cam.width as usize * 4;
            assert_eq!(off[lo..hi], restored[lo..hi]);
        }
    }
}
