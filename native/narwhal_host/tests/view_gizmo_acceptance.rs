// SPDX-License-Identifier: GPL-3.0-or-later
//! Public App input and painter-consumer witnesses for the axis orientation gizmo;
//! no window or Python host.
use narwhal_host::{
    app::App,
    camera::{self},
    document::Document,
    render::Mode,
    ui::Overlay,
    Scene,
};
use narwhal_host_chrome::{content::MenuRow, Target};
use narwhal_ui_core::view_gizmo::GizmoAxis as Ax;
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
/// The default layout's Perspective pane (Top, Perspective, Front, Right).
const PERSP: usize = 1;
fn shown(a: &App) -> Vec<usize> {
    a.hud.view_gizmos.iter().map(|(k, _)| *k).collect()
}
fn gizmo(a: &App, pane: usize) -> &narwhal_host::view_gizmo::Gizmo {
    &a.hud
        .view_gizmos
        .iter()
        .find(|(k, _)| *k == pane)
        .expect("a gizmo for the pane")
        .1
}
fn end(a: &App, pane: usize, axis: Ax) -> (f64, f64) {
    gizmo(a, pane).endpoint(axis).expect("a drawn end-point")
}
fn centre(a: &App, pane: usize) -> (f64, f64) {
    let b = gizmo(a, pane).box_;
    (b[0] + b[2] / 2.0, a.height as f64 - b[1] - b[2] / 2.0)
}
fn click(a: &mut App, (x, y): (f64, f64)) -> narwhal_host::app::Changed {
    let c = a.press_with(x, y, false, false);
    a.release(x, y);
    c
}
fn close(a: [f64; 3], b: [f64; 3]) {
    for k in 0..3 {
        assert!((a[k] - b[k]).abs() < 1e-9, "{a:?} != {b:?}");
    }
}
fn look(a: &App, pane: usize) -> [f64; 3] {
    camera::rotate(a.scene.views[pane].camera.rotation, [0., 0., 1.])
}
/// A perspective camera that looks along no axis, so no end-point flips.
fn oblique(a: &mut App, pane: usize) {
    let cam = &mut a.scene.views[pane].camera;
    cam.rotation = camera::Camera::new(100., 100.).rotation;
    cam.parallel = false;
    cam.target = [3., 4., 5.];
    cam.distance = 42.;
    cam.cplane = camera::CPLANE_RIGHT;
    a.sync();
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
fn only_perspective_panes_have_a_gizmo_in_their_top_right_corner() {
    let mut a = app(false);
    let panes = a.scene.visible_views();
    assert_eq!(panes.len(), 4, "the default layout is four views");
    let persp: Vec<_> = panes
        .iter()
        .copied()
        .filter(|&k| !a.scene.views[k].camera.parallel)
        .collect();
    assert_eq!(persp, [PERSP], "Top, Front and Right are parallel");
    assert_eq!(shown(&a), persp, "parallel panes have no gizmo");
    let cam = a.scene.views[PERSP].camera;
    let g = gizmo(&a, PERSP);
    assert_eq!(g.rotation, cam.rotation, "it follows its own camera");
    // Inside the pane, in its right half and its upper half.
    let (x, y) = centre(&a, PERSP);
    assert!(cam.contains(x, y));
    assert!(x > cam.x0 + cam.width / 2.0 && y < cam.y0 + cam.height / 2.0);
    assert!(!g.list().unwrap().ops.is_empty());
    // One maximized perspective view: one gizmo, in that view's corner.
    a.type_text("MaxViewport\n");
    encode(&mut a);
    let vis = a.scene.visible_views();
    assert_eq!(vis, [PERSP]);
    assert_eq!(shown(&a), [PERSP]);
    let (x, y) = centre(&a, PERSP);
    let cam = a.scene.views[PERSP].camera;
    assert!(cam.contains(x, y) && x > a.width as f64 * 0.75 && y < a.height as f64 * 0.5);
}

#[test]
fn a_pane_that_changes_projection_gains_or_loses_its_gizmo() {
    let mut a = app(false);
    // Top becomes a perspective view: it gains one.
    a.scene.views[0].camera.parallel = false;
    a.sync();
    assert_eq!(shown(&a), [0, PERSP]);
    // The Perspective pane in its ORTHO look keeps its own (the PERSP/ORTHO toggle:
    // orbit and gizmo stay in the parallel look).
    a.scene.views[PERSP].camera.parallel = true;
    a.sync();
    assert_eq!(shown(&a), [0, PERSP]);
    // Top becomes parallel again: it loses its own.
    a.scene.views[0].camera.parallel = true;
    a.sync();
    assert_eq!(shown(&a), [PERSP]);
    // A click where its gizmo was is an ordinary viewport click now.
    let (x, y) = (
        a.scene.views[0].camera.x0 + a.scene.views[0].camera.width - 50.0,
        a.scene.views[0].camera.y0 + 60.0,
    );
    let before = a.scene.views[0].camera;
    click(&mut a, (x, y));
    assert_eq!(a.scene.views[0].camera.rotation, before.rotation);
    // A typed SetView Perspective brings the perspective look back.
    a.scene.active = PERSP;
    a.type_text("SetView World Perspective\n");
    encode(&mut a);
    assert!(!a.scene.views[PERSP].camera.parallel);
    assert_eq!(shown(&a), [PERSP]);
}

#[test]
fn view_options_menu_turns_the_gizmo_off_and_on() {
    let mut a = app(true);
    assert!(a.hud.view_gizmo_enabled, "on by default");
    let at = end(&a, PERSP, Ax::PosX);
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
    let toggle = |a: &mut App| {
        menu_click(a, Target::MenuTitle(menu));
        menu_click(a, Target::MenuRow(vec![menu, row]));
        menu_click(a, Target::MenuRow(vec![menu, row, 0]));
    };
    toggle(&mut a);
    assert!(!a.hud.view_gizmo_enabled);
    assert!(a.hud.view_gizmos.is_empty());
    let before = a.scene.views[PERSP].camera;
    click(&mut a, at);
    assert_eq!(
        a.scene.views[PERSP].camera.rotation, before.rotation,
        "off: no snap"
    );
    toggle(&mut a);
    assert!(a.hud.view_gizmo_enabled);
    assert_eq!(shown(&a), [PERSP]);
}

#[test]
fn hover_lights_the_end_point_and_the_bytes_reach_the_painter_unmodified() {
    let mut a = app(false);
    oblique(&mut a, 0);
    let before = gizmo(&a, 0).bytes().unwrap();
    assert_eq!(gizmo(&a, 0).hover, None);
    let (x, y) = end(&a, 0, Ax::PosZ);
    let c = a.cursor(x, y);
    assert!(c.redraw, "hover redraws");
    assert_eq!(gizmo(&a, 0).hover, Some(Ax::PosZ));
    assert!(gizmo(&a, 0).inside);
    assert_ne!(before, gizmo(&a, 0).bytes().unwrap());
    // Only the pane under the pointer hovers.
    assert_eq!(shown(&a), [0, PERSP]);
    assert_eq!(gizmo(&a, PERSP).hover, None);
    let ops: Vec<_> = a
        .hud
        .view_gizmos
        .iter()
        .flat_map(|(_, g)| g.list().unwrap().ops)
        .collect();
    assert!(ops
        .iter()
        .any(|o| matches!(o, PaintOp::Text{text,..} if text=="X")));
    assert!(ops.iter().any(|o| matches!(o, PaintOp::Tris { .. })));
    let bytes = encode(&mut a);
    let base = decode_v4(&bytes).unwrap();
    let list = Overlay::compose(&a.hud, &bytes).unwrap();
    assert_eq!(list.ops.len(), ops.len() + base.ops.len());
    assert_eq!(list.ops[..ops.len()], ops);
    assert_eq!(list.ops[ops.len()..], base.ops);
    // Leaving the gizmo clears the hover.
    let c = a.cursor(10., 10.);
    assert!(c.redraw);
    assert_eq!(gizmo(&a, 0).hover, None);
    assert!(!gizmo(&a, 0).inside);
    // The gizmo follows a camera change.
    a.scene.views[0].camera.orbit(44.0, 26.0);
    a.sync();
    assert_eq!(gizmo(&a, 0).rotation, a.scene.views[0].camera.rotation);
}

#[test]
fn each_end_point_snaps_its_pane_to_that_axis_view_and_keeps_the_frame() {
    let cases = [
        (Ax::PosX, [1., 0., 0.], "+X"),
        (Ax::NegX, [-1., 0., 0.], "-X"),
        (Ax::PosY, [0., 1., 0.], "+Y"),
        (Ax::NegY, [0., -1., 0.], "-Y"),
        (Ax::PosZ, [0., 0., 1.], "+Z"),
        (Ax::NegZ, [0., 0., -1.], "-Z"),
    ];
    for (axis, normal, name) in cases {
        let mut a = app(false);
        let k = 1;
        oblique(&mut a, k);
        let old: Vec<_> = (0..4)
            .filter(|&p| p != k)
            .map(|p| a.scene.views[p].camera)
            .collect();
        let c = {
            let p = end(&a, k, axis);
            click(&mut a, p)
        };
        assert!(c.redraw && !c.geometry, "{name}");
        let cam = a.scene.views[k].camera;
        assert_eq!(a.scene.active, k, "the clicked pane becomes active");
        // It stays a perspective view (so its gizmo stays) looking along the axis.
        assert!(!cam.parallel, "{name}");
        assert_eq!(shown(&a), [k], "{name}");
        assert_eq!((cam.target, cam.distance), ([3., 4., 5.], 42.));
        close(look(&a, k), normal);
        assert_eq!(cam.cplane, camera::CPLANE_RIGHT, "{name}: the CPlane stays");
        assert_eq!(a.scene.views[k].name, "Perspective", "{name}");
        let now: Vec<_> = (0..4)
            .filter(|&p| p != k)
            .map(|p| a.scene.views[p].camera)
            .collect();
        assert_eq!(old, now, "{name}: other panes keep their cameras");
        assert!(a.scene.doc.objects.is_empty() && a.scene.selected.is_empty());
    }
}

#[test]
fn clicking_the_axis_the_pane_already_looks_along_flips_to_the_opposite_view() {
    let mut a = app(false);
    let k = PERSP;
    oblique(&mut a, k);
    {
        let p = end(&a, k, Ax::PosZ);
        click(&mut a, p)
    };
    close(look(&a, k), [0., 0., 1.]);
    // Looking down +Z, the +Z end-point is the front-most disc at the centre.
    assert_eq!(
        gizmo(&a, k).hit(centre(&a, k).0, centre(&a, k).1),
        Some(Ax::PosZ)
    );
    {
        let p = end(&a, k, Ax::PosZ);
        click(&mut a, p)
    };
    close(look(&a, k), [0., 0., -1.]);
    {
        let p = end(&a, k, Ax::PosX);
        click(&mut a, p)
    };
    {
        let p = end(&a, k, Ax::PosX);
        click(&mut a, p)
    };
    close(look(&a, k), [-1., 0., 0.]);
}

#[test]
fn hit_tests_are_per_pane_in_split_views() {
    let mut a = app(false);
    for k in 0..4 {
        oblique(&mut a, k);
    }
    for k in 0..4 {
        let (x, y) = end(&a, k, Ax::NegY);
        for (p, g) in &a.hud.view_gizmos {
            assert_eq!(
                g.hit(x, y).is_some(),
                *p == k,
                "point of pane {k} vs gizmo {p}"
            );
        }
        let others: Vec<_> = (0..4)
            .filter(|&p| p != k)
            .map(|p| a.scene.views[p].camera)
            .collect();
        click(&mut a, (x, y));
        assert_eq!(a.scene.active, k);
        close(look(&a, k), [0., -1., 0.]);
        let now: Vec<_> = (0..4)
            .filter(|&p| p != k)
            .map(|p| a.scene.views[p].camera)
            .collect();
        assert_eq!(others, now);
        oblique(&mut a, k);
    }
    // After a resize the gizmo moves with its pane.
    let before = centre(&a, 3);
    a.resize(1500, 900);
    encode(&mut a);
    let after = centre(&a, 3);
    assert_ne!(before, after);
    assert!(a.scene.views[3].camera.contains(after.0, after.1));
}

#[test]
fn dragging_the_gizmo_orbits_only_that_pane_and_never_snaps() {
    let mut a = app(false);
    let k = 2;
    oblique(&mut a, k);
    let (x, y) = end(&a, k, Ax::PosX);
    let before = a.scene.views[k].camera;
    let others: Vec<_> = (0..4)
        .filter(|&p| p != k)
        .map(|p| a.scene.views[p].camera)
        .collect();
    a.press_with(x, y, false, false);
    // Within the click slop nothing turns yet.
    a.cursor(x + 2., y);
    assert_eq!(a.scene.views[k].camera.rotation, before.rotation);
    let c = a.cursor(x + 40., y + 25.);
    assert!(c.redraw);
    let mid = a.scene.views[k].camera.rotation;
    assert_ne!(mid, before.rotation, "the drag orbits");
    assert_eq!(gizmo(&a, k).rotation, mid, "the gizmo follows the orbit");
    a.cursor(x + 80., y + 25.);
    a.release(x + 80., y + 25.);
    let cam = a.scene.views[k].camera;
    assert_ne!(cam.rotation, mid, "every move orbits");
    assert_eq!(
        (cam.target, cam.distance, cam.parallel),
        (before.target, before.distance, before.parallel)
    );
    assert_eq!(cam.cplane, before.cplane, "an orbit is no axis snap");
    assert_eq!(a.scene.views[k].name, before_name(&a, k));
    let now: Vec<_> = (0..4)
        .filter(|&p| p != k)
        .map(|p| a.scene.views[p].camera)
        .collect();
    assert_eq!(others, now);
    assert!(a.scene.selected.is_empty() && a.hud.sel_rect.is_none());
    // Returning to the press point is still a drag, not a click.
    let (x, y) = end(&a, k, Ax::PosX);
    let turned = a.scene.views[k].camera.rotation;
    a.press_with(x, y, false, false);
    a.cursor(x + 30., y);
    a.cursor(x, y);
    a.release(x, y);
    assert_ne!(a.scene.views[k].camera.rotation, turned);
    // A snap would look exactly along an axis; an orbit does not.
    let d = look(&a, k);
    assert!(
        d.iter().all(|c| (c.abs() - 1.0).abs() > 1e-6),
        "no snap after a drag: {d:?}"
    );
}
fn before_name(a: &App, k: usize) -> String {
    // `oblique` leaves the pane's own name; an orbit never renames it.
    a.scene.views[k].name.clone()
}

#[test]
fn a_snap_and_a_whole_drag_are_each_one_view_undo_step() {
    let mut a = app(false);
    let k = 1;
    oblique(&mut a, k);
    let start = a.scene.views[k].camera;
    {
        let p = end(&a, k, Ax::NegY);
        click(&mut a, p)
    };
    let front = a.scene.views[k].camera;
    assert_ne!(front.rotation, start.rotation);
    let (x, y) = end(&a, k, Ax::PosX);
    a.press_with(x, y, false, false);
    for step in 1..=5 {
        a.cursor(x + 12. * step as f64, y);
    }
    a.release(x + 60., y);
    let orbited = a.scene.views[k].camera;
    assert_ne!(orbited.rotation, front.rotation);
    a.scene.active = k;
    a.type_text("UndoView\n");
    assert_eq!(
        a.scene.views[k].camera.rotation, front.rotation,
        "the drag is one step"
    );
    a.type_text("UndoView\n");
    let back = a.scene.views[k].camera;
    assert_eq!(
        (back.rotation, back.parallel),
        (start.rotation, start.parallel),
        "the snap is one step"
    );
    a.type_text("RedoView\n");
    assert_eq!(a.scene.views[k].camera.rotation, front.rotation);
    a.type_text("RedoView\n");
    assert_eq!(a.scene.views[k].camera.rotation, orbited.rotation);
}

#[test]
fn a_running_command_does_not_take_a_gizmo_click_as_a_point() {
    let mut a = app(false);
    a.type_text("Line\n");
    let prompt = a.prompt();
    let at = end(&a, PERSP, Ax::PosZ);
    click(&mut a, at);
    assert_eq!(a.prompt(), prompt);
    assert!(a.scene.doc.objects.is_empty());
    a.type_text("0,0,0\n2,0,0\n");
    assert_eq!(a.scene.doc.objects.len(), 1);
}

#[test]
fn a_popup_above_the_gizmo_keeps_input_priority() {
    let mut a = app(false);
    let (x, y) = centre(&a, PERSP);
    let before = a.scene.views[PERSP].camera;
    a.hud.choose_popup = Some(([x - 10., y - 10.], vec!["Choose object".into()]));
    encode(&mut a);
    a.click(x, y);
    assert_eq!(a.scene.views[PERSP].camera, before);
    assert!(a.hud.choose_popup.is_none());
}

#[test]
fn offscreen_native_painter_changes_pixels_only_in_the_gizmo_boxes() {
    use narwhal_host::render::{Gpu, Offscreen, Renderer};
    let mut a = app(false);
    let gfx = Gpu::new(None, Gpu::instance()).expect("headless GPU adapter");
    let target = Offscreen::new(&gfx, a.width, a.height);
    let mut renderer = Renderer::new(&gfx, narwhal_host::render::viewport_format(&gfx));
    a.scene.upload(&gfx, &mut renderer);
    let mut overlay = Overlay::new(&gfx, narwhal_host::render::UI_FORMAT).unwrap();
    let paint = |a: &mut App, overlay: &mut Overlay| {
        a.scene
            .draw(&gfx, &renderer, &target.color_view, &target.depth_view);
        overlay
            .paint(&gfx, &mut a.hud, &target.ui_view, a.width, a.height)
            .unwrap();
        target.read(&gfx)
    };
    let toggle = |a: &mut App| {
        a.type_text("ViewGizmo\n");
        encode(a);
    };
    let on = paint(&mut a, &mut overlay);
    let boxes: Vec<_> = a
        .hud
        .view_gizmos
        .iter()
        .map(|(k, g)| (*k, g.box_))
        .collect();
    assert_eq!(boxes.len(), 1, "only the perspective pane");
    toggle(&mut a);
    assert!(a.hud.view_gizmos.is_empty());
    let off = paint(&mut a, &mut overlay);
    for (pane, b) in boxes {
        let cam = a.scene.views[pane].camera;
        let mut changed = 0;
        for y in cam.y0 as usize..(cam.y0 + cam.height) as usize {
            for x in cam.x0 as usize..(cam.x0 + cam.width) as usize {
                let i = (y * a.width as usize + x) * 4;
                if off[i..i + 4] != on[i..i + 4] {
                    let ly = a.height as f64 - y as f64;
                    assert!(
                        x as f64 >= b[0] - 1.
                            && x as f64 <= b[0] + b[2] + 1.
                            && ly >= b[1] - 1.
                            && ly <= b[1] + b[2] + 1.,
                        "pixel {x},{y} outside the gizmo"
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
            assert!(
                on[lo..hi] == restored[lo..hi],
                "row {y} differs after turning it back on"
            );
        }
    }
}

/// OURS #1617 (review policy): the opt-in `view_gizmo_all_panes` preference is
/// the only way parallel panes get a gizmo; off (the default) the
/// Perspective-only witnesses above stand. With it on, a click in a parallel
/// pane turns it along the axis and keeps it parallel -- projection changes
/// belong to the PERSP/ORTHO chip and the Set View menus, never the gizmo.
#[test]
fn the_opt_in_preference_shows_the_gizmo_in_parallel_panes_too() {
    let mut a = app(false);
    assert_eq!(shown(&a), [PERSP], "default: perspective panes only");
    a.hud.view_gizmo_all_panes = true;
    a.sync();
    assert_eq!(shown(&a), a.scene.visible_views().to_vec());
    let top = 0;
    let before = a.scene.views[top].camera;
    assert!(before.parallel);
    let p = end(&a, top, Ax::NegY);
    click(&mut a, p);
    let cam = a.scene.views[top].camera;
    assert_ne!(cam.rotation, before.rotation, "the click snapped");
    assert!(cam.parallel, "the projection is kept");
    assert_eq!(a.scene.views[top].name, "Top", "the name is kept");
    assert_eq!(cam.cplane, before.cplane, "the CPlane is kept");
    close(look(&a, top), [0., -1., 0.]);
    a.hud.view_gizmo_all_panes = false;
    a.sync();
    assert_eq!(shown(&a), [PERSP], "turning it off restores the default");
}
