// SPDX-License-Identifier: GPL-3.0-or-later
//! The display worker and the renderer-drawn Gumball move (MEASURED 200 objects: a
//! scene upload's CPU work was 50-150 ms on the event loop, a view rescale's
//! re-tessellation 12-29 ms, and a move drag re-uploaded the scene at its start and
//! drew its wires through the overlay at ~40 ms a frame). Each cheaper path draws the
//! pixels of the path it replaces.
use super::*;
use crate::app::tests::{app, typed};
use crate::app::App;

fn test_device() -> Option<Gpu> {
    Gpu::new(None, Gpu::instance())
        .map_err(|e| eprintln!("{e}: skipped"))
        .ok()
}

/// Boxes, spheres, cylinders and circles (or only circles) in a grid, all selected.
fn scene(n: usize, circles_only: bool) -> App {
    let mut a = app();
    for k in 0..n {
        let (x, y) = ((k % 8) as f64 * 2.5 - 9.0, (k / 8) as f64 * 2.5 - 6.0);
        let cmd = match if circles_only { 3 } else { k % 4 } {
            0 => format!("Box\n{x},{y},0\n{},{},0\n1\n", x + 1.0, y + 1.0),
            1 => format!("Cylinder\n{x},{y},0\n0.8\n2\n"),
            2 => format!("Sphere\n{x},{y},1\n0.9\n"),
            _ => format!("Circle\n{x},{y},0\n0.7\n"),
        };
        typed(&mut a, &cmd);
    }
    assert_eq!(a.scene.doc.objects.len(), n, "{:?}", a.hud.cmd.transcript());
    a.scene.selected = (0..n as u32).collect();
    a.sync();
    a
}

fn draw(dev: &Gpu, r: &Renderer, cam: &Camera, mode: Mode) -> Vec<u8> {
    let mut cam = *cam;
    cam.x0 = 0.0;
    cam.y0 = 0.0;
    let t = Offscreen::new(dev, cam.width as u32, cam.height as u32);
    r.draw_view(dev, &cam, mode, &t.color_view, &t.depth_view, true);
    t.read(dev)
}

/// [`draw`] without the grid. The old hidden-upload path drew the hidden selection's
/// wires at alpha 0, which still wrote depth and so cut the grid along them; the drawn
/// move leaves them out (the grid shows there, as with nothing hidden).
fn draw_gridless(dev: &Gpu, r: &Renderer, cam: &Camera, mode: Mode) -> Vec<u8> {
    let mut cam = *cam;
    cam.x0 = 0.0;
    cam.y0 = 0.0;
    let t = Offscreen::new(dev, cam.width as u32, cam.height as u32);
    let none = narwhal_ui_core::grid_render::GridSettings {
        show_grid: false,
        show_axes: false,
        ..Default::default()
    };
    r.draw_view_grid(dev, &cam, mode, none, &t.color_view, &t.depth_view, true);
    t.read(dev)
}

/// Pixels whose channels differ by more than `tol` levels.
fn differing(a: &[u8], b: &[u8], tol: u8) -> usize {
    assert_eq!(a.len(), b.len());
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(p, q)| p.iter().zip(*q).any(|(x, y)| x.abs_diff(*y) > tol))
        .count()
}

/// A move and a turn about Z (20 degrees), as a Gumball drag's running matrix.
const DRAG: [f64; 16] = {
    let (c, s) = (0.9396926207859084, 0.3420201433256687);
    [
        c, -s, 0.0, 1.5, //
        s, c, 0.0, -0.5, //
        0.0, 0.0, 1.0, 0.25, //
        0.0, 0.0, 0.0, 1.0,
    ]
};

const IDENTITY: [f64; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

const MODES: [Mode; 8] = [
    Mode::Shaded,
    Mode::Rendered,
    Mode::Ghosted,
    Mode::XRay,
    Mode::Wireframe,
    Mode::Technical,
    Mode::Pen,
    Mode::Monochrome,
];

/// An upload built on the display worker (vertex arrays AND GPU buffers there; the
/// event loop only swaps them in) draws exactly the pixels of the upload built on the
/// event loop, in every display mode -- and builds nothing on the calling thread.
#[test]
fn a_worker_build_draws_the_upload_s_pixels() {
    let Some(dev) = test_device() else { return };
    let mut a = scene(24, false);
    a.scene.selected = (0..24).step_by(3).collect();
    let cam = *a.scene.camera();
    let mut here = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut here);
    assert_eq!(here.ui_builds, 1);
    let mut there = Renderer::new(&dev, viewport_format(&dev));
    let mut w = BuildWorker::spawn(&dev).unwrap();
    let job = there.begin_build(a.scene.upload_input(there.mode));
    assert!(there.building());
    w.send_upload(job);
    let Some(WorkerDone::Upload(b)) = w.take() else {
        panic!("no build came back")
    };
    there.commit(&dev, *b);
    a.scene.upload_pictures(&dev, &mut there);
    a.scene.upload_previews(&dev, &mut there);
    assert_eq!(
        there.ui_builds, 0,
        "the worker's build ran on the event loop"
    );
    assert!(!there.building());
    assert_eq!(there.uploaded_selection(), &a.scene.selected[..]);
    for mode in MODES {
        let (p, q) = (
            draw(&dev, &here, &cam, mode),
            draw(&dev, &there, &cam, mode),
        );
        assert_eq!(differing(&p, &q, 0), 0, "{mode:?}: worker pixels differ");
    }
    // The second build reuses the caches the first returned (they came back).
    let job = there.begin_build(a.scene.upload_input(there.mode));
    w.send_upload(job);
    let Some(WorkerDone::Upload(b)) = w.take() else {
        panic!("no second build")
    };
    let work = there.outline_cache.edge_work;
    there.commit(&dev, *b);
    assert_eq!(
        there.outline_cache.edge_work, work,
        "the returned outline cache rebuilt unchanged owners"
    );
}

/// A Gumball move the renderer draws -- the selection's faces from the split shaded
/// buffer under the drag matrix, every other display of it left out -- shows the pixels
/// of the old path: an upload hiding the selection plus a CPU-taken preview under the
/// matrix. No upload happens at its start.
#[test]
fn the_drawn_move_shows_the_hidden_upload_s_pixels() {
    let Some(dev) = test_device() else { return };
    let mut a = scene(24, false);
    a.scene.selected = (0..24).filter(|k| k % 3 != 1).collect();
    let cam = *a.scene.camera();
    let sel = a.scene.selected.clone();
    let colors = a.scene.colors(Mode::Shaded, false);
    // The old path: the selection hidden by an upload, its triangles moved by the preview.
    let mut old = Renderer::new(&dev, viewport_format(&dev));
    a.scene.drag_hidden = sel.clone();
    a.scene.upload(&dev, &mut old);
    old.set_preview(
        &dev,
        &crate::preview::transformed(&a.scene.shaded, &sel, &IDENTITY),
        Some(&colors),
    );
    old.set_preview_matrix(Some(DRAG));
    a.scene.drag_hidden.clear();
    // The new path: one ordinary upload; the drag only sets the matrix.
    let mut new = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut new);
    let still = draw(&dev, &new, &cam, Mode::Shaded);
    new.draw_moved_wires = false;
    new.set_moving(Some(DRAG));
    let px = cam.width as usize * cam.height as usize;
    for mode in [
        Mode::Shaded,
        Mode::Rendered,
        Mode::Ghosted,
        Mode::XRay,
        Mode::Monochrome,
    ] {
        let (p, q) = (
            draw_gridless(&dev, &old, &cam, mode),
            draw_gridless(&dev, &new, &cam, mode),
        );
        let off = differing(&p, &q, 3);
        assert!(
            off * 2000 <= px,
            "{mode:?}: the drawn move differs from the hidden upload at {off} of {px} pixels"
        );
    }
    let moved = draw(&dev, &new, &cam, Mode::Shaded);
    assert!(
        differing(&still, &moved, 8) * 50 > px,
        "fixture: the move must show"
    );
    new.set_moving(None);
    assert_eq!(
        differing(&still, &draw(&dev, &new, &cam, Mode::Shaded), 0),
        0,
        "the drag's end restores the display without an upload"
    );
}

/// The moved wires (the selection's own wire quads under the drag matrix) are the
/// pixels of the wires moved on the CPU and drawn the same way.
#[test]
fn the_moved_wires_are_the_selection_s_wires_moved() {
    let Some(dev) = test_device() else { return };
    let a = scene(16, true);
    let cam = *a.scene.camera();
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let none = draw(&dev, &r, &cam, Mode::Shaded);
    r.set_moving(Some(DRAG));
    let gpu_moved = draw(&dev, &r, &cam, Mode::Shaded);
    // The same wires moved on the CPU (about the same display origin), drawn unmoved.
    let mut input = a.scene.upload_input(r.mode);
    let mut wires = (*input.wires).clone();
    for p in &mut wires.points {
        *p = narwhal_host_gumball::apply(&DRAG, *p);
    }
    input.wires = std::sync::Arc::new(wires);
    let mut cpu = Renderer::new(&dev, viewport_format(&dev));
    cpu.upload_now(&dev, input);
    cpu.set_moving(Some(IDENTITY));
    let cpu_moved = draw(&dev, &cpu, &cam, Mode::Shaded);
    let px = cam.width as usize * cam.height as usize;
    let shown = differing(&none, &gpu_moved, 8);
    assert!(
        shown * 400 > px,
        "fixture: the moved wires cover {shown} px"
    );
    let off = differing(&gpu_moved, &cpu_moved, 24);
    assert!(
        off * 20 <= shown,
        "the moved wires differ from the CPU-moved wires at {off} of {shown} pixels"
    );
}

/// With a display worker a view rescale and a Gumball move make no shaded mesh, wires
/// or upload on the event loop; the worker's display is the one the event loop made.
#[test]
fn zoom_and_drag_tessellate_nothing_on_the_event_loop() {
    // Zoomed OUT (coarser exact displays: the test stays fast).
    let mut a = scene(8, false);
    let mut sync = scene(8, false);
    a.scene.background_builds = true;
    a.scene.gpu_drag = true;
    let before = a.scene.ui_tessellations;
    for s in [&mut a.scene, &mut sync.scene] {
        for v in &mut s.views {
            v.camera.distance *= 2.0;
        }
    }
    assert!(a.scene.refresh_wires(), "fixture: the zoom rescales");
    assert!(sync.scene.refresh_wires());
    assert_eq!(
        a.scene.ui_tessellations, before,
        "the zoom tessellated here"
    );
    assert!(!a.scene.refresh_wires(), "asked once, not per frame");
    let job = a.scene.display_job().expect("a display job");
    assert!(a.scene.display_job().is_none(), "one job at a time");
    let Ok(WorkerDone::Display(d)) = std::thread::spawn(job).join() else {
        panic!("no display came back")
    };
    let gen = a.scene.shaded_generation;
    assert!(a.scene.take_display(*d));
    assert_eq!(a.scene.shaded_generation, gen + 1);
    assert_eq!(a.scene.ui_tessellations, before);
    assert_eq!(a.scene.shaded.positions, sync.scene.shaded.positions);
    assert_eq!(a.scene.shaded.triangles, sync.scene.shaded.triangles);
    assert_eq!(a.scene.wires.points, sync.scene.wires.points);
    assert_eq!(a.scene.wires.offsets, sync.scene.wires.offsets);
    assert_eq!(a.scene.wires.solid_edge, sync.scene.wires.solid_edge);
    // A stale display (the scene was rebuilt meanwhile) is dropped.
    for v in &mut a.scene.views {
        v.camera.distance *= 2.0;
    }
    assert!(a.scene.refresh_wires());
    let job = a.scene.display_job().unwrap();
    let selected = a.scene.selected.clone();
    a.scene.rebuild();
    a.scene.selected = selected;
    let Ok(WorkerDone::Display(d)) = std::thread::spawn(job).join() else {
        panic!()
    };
    assert!(!a.scene.take_display(*d), "a stale display swapped in");
    // The move: no upload, no taken triangles, only the matrix.
    let t = a.scene.ui_tessellations;
    let sel = a.scene.selected.clone();
    a.scene.upload_dirty = false;
    a.scene.set_drag_hidden(sel.clone());
    a.scene.set_moved_preview(&sel, &DRAG);
    assert!(a.scene.drawn_moving);
    assert!(!a.scene.upload_dirty, "the drag's start re-uploaded");
    assert!(
        a.scene.preview.triangles.is_empty(),
        "the drag took triangles"
    );
    assert_eq!(a.scene.moving, Some(DRAG));
    assert!(a.scene.moving_dirty);
    assert_eq!(a.scene.ui_tessellations, t);
    a.scene.set_drag_hidden(Vec::new());
    assert!(!a.scene.drawn_moving && a.scene.moving.is_none());
    assert!(!a.scene.upload_dirty, "the drag's end re-uploaded");
}

/// A move the renderer cannot draw (a pane in a line mode outlines every owner) keeps
/// the upload path.
#[test]
fn a_line_mode_pane_keeps_the_upload_path() {
    let mut a = scene(4, false);
    a.scene.gpu_drag = true;
    let k = a.scene.visible_views()[0];
    a.scene.views[k].mode = Mode::Pen;
    let sel = a.scene.selected.clone();
    a.scene.upload_dirty = false;
    a.scene.set_drag_hidden(sel.clone());
    assert!(!a.scene.drawn_moving);
    assert!(a.scene.upload_dirty);
}

/// An applied move keeps drawing moved until an upload begun after it lands (its
/// result), never snapping back at the release; a build begun before does not end it.
#[test]
fn an_applied_move_draws_moved_until_its_upload_lands() {
    let Some(dev) = test_device() else { return };
    let a = scene(4, false);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    r.set_moving(Some(DRAG));
    let early = r.begin_build(a.scene.upload_input(r.mode));
    r.end_moving_after_next_build();
    assert_eq!(r.moving(), Some(DRAG), "ended before its upload");
    r.commit(&dev, build(early));
    assert_eq!(r.moving(), Some(DRAG), "an older build ended it");
    a.scene.upload(&dev, &mut r);
    assert_eq!(r.moving(), None, "its upload did not end it");
}

/// A worker build also builds every visible pane's silhouettes (OURS; MEASURED 1000
/// selected solids: 4-8 ms a pane on the event loop the frame an upload landed), so
/// that frame builds none -- and draws the pixels of silhouettes built when drawn.
#[test]
fn a_worker_build_brings_every_pane_s_silhouettes() {
    let Some(dev) = test_device() else { return };
    let mut a = scene(24, false);
    a.scene.maximize(false);
    assert!(a.scene.visible_views().len() > 1, "the four-view layout");
    let (w, h) = a.scene.visible_views().iter().fold((1, 1), |(w, h), &k| {
        let c = &a.scene.views[k].camera;
        (
            w.max((c.x0 + c.width) as u32),
            h.max((c.y0 + c.height) as u32),
        )
    });
    let frame = |r: &Renderer| {
        let t = Offscreen::new(&dev, w, h);
        a.scene.draw(&dev, r, &t.color_view, &t.depth_view);
        t.read(&dev)
    };
    let mut here = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut here);
    let mut there = Renderer::new(&dev, viewport_format(&dev));
    let mut w0 = BuildWorker::spawn(&dev).unwrap();
    w0.send_upload(there.begin_build(a.scene.upload_input(there.mode)));
    let Some(WorkerDone::Upload(b)) = w0.take() else {
        panic!("no build came back")
    };
    there.commit(&dev, *b);
    let q = frame(&there);
    assert_eq!(
        there.silhouette_builds.get(),
        0,
        "the frame the upload landed built silhouettes on the event loop"
    );
    let p = frame(&here);
    assert_eq!(
        here.silhouette_builds.get(),
        a.scene.visible_views().len() as u64,
        "the event-loop upload's panes build their own"
    );
    assert_eq!(
        differing(&p, &q, 0),
        0,
        "worker-built silhouettes draw differently"
    );
    // A pane whose camera moved after the build began rebuilds its own.
    let mut moved = a.scene.views[a.scene.visible_views()[0]].camera;
    moved.orbit(0.2, 0.1);
    let t = Offscreen::new(&dev, w, h);
    there.draw_view(
        &dev,
        &moved,
        Mode::Shaded,
        &t.color_view,
        &t.depth_view,
        true,
    );
    assert_eq!(
        there.silhouette_builds.get(),
        1,
        "a moved pane kept stale silhouettes"
    );
}

/// Writes `img` as `<NW_SHOT_DIR>/<name>.png` when that variable is set (screenshots
/// for a visual check; nothing otherwise).
fn shot(name: &str, cam: &Camera, img: &[u8]) {
    if let Some(dir) = std::env::var_os("NW_SHOT_DIR") {
        let png = crate::document::encode_png(cam.width as u32, cam.height as u32, img).unwrap();
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.png")), png).unwrap();
    }
}

/// Far away (a translation no pane sees): faces drawn under it leave the view.
const AWAY: [f64; 16] = [
    1.0, 0.0, 0.0, 1.0e4, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// Each display mode draws a moving object's faces as it draws the still ones'.
#[test]
fn drag_faces_follow_the_pane_mode() {
    assert_eq!(drag_faces(Mode::Shaded), DragFaces::Lit);
    assert_eq!(drag_faces(Mode::Rendered), DragFaces::White);
    assert_eq!(drag_faces(Mode::Ghosted), DragFaces::Ghosted);
    assert_eq!(drag_faces(Mode::XRay), DragFaces::XRay);
    assert_eq!(drag_faces(Mode::Monochrome), DragFaces::Monochrome);
    for m in [Mode::Wireframe, Mode::Technical, Mode::Pen, Mode::Artistic] {
        assert_eq!(drag_faces(m), DragFaces::None, "{m:?}");
    }
}

/// The renderer-drawn Gumball move (the live window's route, a library-placed object
/// moved included): in a Wireframe or line-mode pane no moved faces draw (owner bug
/// report: the object looked shaded while moving), in a face mode they do.
#[test]
fn a_wireframe_pane_mid_drag_draws_no_moved_faces() {
    let Some(dev) = test_device() else { return };
    let a = scene(8, false);
    let cam = *a.scene.camera();
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    r.draw_moved_wires = false;
    for mode in MODES {
        r.set_moving(Some(DRAG));
        let near = draw_gridless(&dev, &r, &cam, mode);
        r.set_moving(Some(AWAY));
        let away = draw_gridless(&dev, &r, &cam, mode);
        let faces = differing(&near, &away, 3);
        if drag_faces(mode) == DragFaces::None {
            assert_eq!(faces, 0, "{mode:?}: moved faces drew at {faces} px");
        } else {
            assert!(faces > 500, "{mode:?}: fixture: moved faces at {faces} px");
        }
    }
    // As the live window draws it (moved wires on), for the screenshot check.
    r.draw_moved_wires = true;
    r.set_moving(Some(DRAG));
    for mode in [Mode::Wireframe, Mode::Shaded] {
        shot(
            &format!("mid_drag_{mode:?}"),
            &cam,
            &draw(&dev, &r, &cam, mode),
        );
    }
}

/// The CPU route (no renderer-drawn move): the selection's moved preview follows the
/// pane mode too, while a construction ghost (no object colours) still draws.
#[test]
fn a_wireframe_pane_draws_no_shaded_moved_preview() {
    let Some(dev) = test_device() else { return };
    let mut a = scene(8, false);
    let cam = *a.scene.camera();
    let sel = a.scene.selected.clone();
    let colors = a.scene.colors(Mode::Shaded, false);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.drag_hidden = sel.clone();
    a.scene.upload(&dev, &mut r);
    let bare = draw_gridless(&dev, &r, &cam, Mode::Wireframe);
    let moved = crate::preview::transformed(&a.scene.shaded, &sel, &IDENTITY);
    r.set_preview(&dev, &moved, Some(&colors));
    r.set_preview_matrix(Some(DRAG));
    let with = draw_gridless(&dev, &r, &cam, Mode::Wireframe);
    assert_eq!(
        differing(&bare, &with, 3),
        0,
        "a shaded preview drew in Wireframe"
    );
    let shaded = draw_gridless(&dev, &r, &cam, Mode::Shaded);
    r.set_preview(&dev, &Default::default(), None);
    let shaded_bare = draw_gridless(&dev, &r, &cam, Mode::Shaded);
    assert!(
        differing(&shaded, &shaded_bare, 3) > 500,
        "fixture: Shaded shows it"
    );
    r.set_preview(&dev, &moved, None);
    let ghost = draw_gridless(&dev, &r, &cam, Mode::Wireframe);
    assert!(
        differing(&bare, &ghost, 3) > 500,
        "a construction ghost still draws"
    );
}

/// Rendered draws each object in its own colour, not white (owner bug report).
#[test]
fn rendered_draws_objects_in_their_own_colour() {
    let Some(dev) = test_device() else { return };
    let mut a = scene(8, false);
    a.scene.selected.clear();
    for o in &mut a.scene.doc.objects {
        o.color = [220, 30, 30, 255];
    }
    a.sync();
    let cam = *a.scene.camera();
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let img = draw_gridless(&dev, &r, &cam, Mode::Rendered);
    shot("rendered_red", &cam, &img);
    let red = img
        .chunks_exact(4)
        .filter(|p| p[0] as i32 - p[1] as i32 > 60 && p[0] as i32 - p[2] as i32 > 60)
        .count();
    let px = cam.width as usize * cam.height as usize;
    assert!(
        red > 500,
        "red objects drew red at only {red} of {px} px in Rendered"
    );
}

/// Wireframe silhouettes of moving objects do not stay behind at the old place while a
/// Gumball move draws them moved (owner report): with everything moving (and the
/// moved wires off) the pane is the empty scene's.
#[test]
fn a_wireframe_pane_mid_drag_leaves_no_silhouettes_behind() {
    let Some(dev) = test_device() else { return };
    let a = scene(8, false);
    let cam = *a.scene.camera();
    let empty = Renderer::new(&dev, viewport_format(&dev));
    let bare = draw_gridless(&dev, &empty, &cam, Mode::Wireframe);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let still = draw_gridless(&dev, &r, &cam, Mode::Wireframe);
    assert!(
        differing(&bare, &still, 3) > 500,
        "fixture: the scene shows"
    );
    r.draw_moved_wires = false;
    r.set_moving(Some(DRAG));
    let left = differing(&bare, &draw_gridless(&dev, &r, &cam, Mode::Wireframe), 3);
    assert_eq!(left, 0, "{left} px of outline stayed behind");
}

/// Rendered shows an object's render material colour even when its display colour
/// comes from its layer (owner report); Shaded keeps the display colour.
#[test]
fn rendered_uses_the_render_material_colour() {
    let Some(dev) = test_device() else { return };
    let mut a = scene(8, false);
    a.scene.selected.clear();
    {
        let d = &mut a.history.authority.as_mut().unwrap().doc;
        let layer = d.current_layer();
        let mut t = d.begin("Gold");
        let gold = t.add_material("Gold", [255, 200, 0, 255]).unwrap();
        t.set_layer_material(layer, Some(gold)).unwrap();
        t.commit();
    }
    let d = &a.history.authority.as_ref().unwrap().doc;
    let rc = crate::authority::render_colors(d, &a.scene.doc);
    assert_eq!(rc.len(), 8, "every object has the layer's material");
    assert_eq!(
        crate::authority::display_cache(d).unwrap().render_colors,
        rc,
        "the display cache carries them"
    );
    a.scene.doc.render_colors = rc;
    a.sync();
    let cam = *a.scene.camera();
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    a.scene.upload(&dev, &mut r);
    let gold = |img: &[u8]| {
        img.chunks_exact(4)
            .filter(|p| p[0] > 120 && p[1] > 80 && (p[0] as i32 - p[2] as i32) > 70)
            .count()
    };
    let rendered = draw_gridless(&dev, &r, &cam, Mode::Rendered);
    shot("rendered_material_gold", &cam, &rendered);
    assert!(
        gold(&rendered) > 500,
        "gold at {} px in Rendered",
        gold(&rendered)
    );
    let shaded = draw_gridless(&dev, &r, &cam, Mode::Shaded);
    assert!(
        gold(&shaded) < 50,
        "Shaded keeps the display colour ({} gold px)",
        gold(&shaded)
    );
}

/// The env var that makes [`close_while_building_child`] act (it is a no-op otherwise).
const CLOSE_CHILD: &str = "NARWHAL_TEST_CLOSE_WHILE_BUILDING";

/// The window's close, in a child process: uploads out on the display worker, then the
/// worker, renderer and device dropped and the process ended -- what `narwhal-host`
/// does when its window closes while the worker is still building.
#[test]
fn close_while_building_child() {
    if std::env::var_os(CLOSE_CHILD).is_none() {
        return;
    }
    let Some(dev) = test_device() else {
        std::process::exit(0)
    };
    let a = scene(48, false);
    let mut r = Renderer::new(&dev, viewport_format(&dev));
    let mut w = BuildWorker::spawn(&dev).unwrap();
    for _ in 0..3 {
        let job = r.begin_build(a.scene.upload_input(r.mode));
        w.send_upload(job);
        r.caches_away = false;
    }
    drop(w);
    drop(r);
    drop(dev);
    std::process::exit(0)
}

/// Closing while the display worker builds ends cleanly (the run that segfaulted:
/// exit 139 when the process ended with the worker still making GPU buffers). Loops
/// the close in fresh processes; every one must exit 0.
#[test]
fn closing_while_the_worker_builds_never_crashes() {
    if std::env::var_os(CLOSE_CHILD).is_some() || test_device().is_none() {
        return;
    }
    let exe = std::env::current_exe().unwrap();
    for run in 0..12 {
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "render::worker_tests::close_while_building_child",
            ])
            .args(["--test-threads", "1", "--nocapture"])
            .env(CLOSE_CHILD, "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "run {run}: {:?}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
