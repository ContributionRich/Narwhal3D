// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening a document builds the display mesh of each visible object once, and none for
//! a hidden object (#1244).
use super::load_open_tests::scratch;
use super::tests::{app, last, typed};
use super::*;
use crate::document::{Document, Geometry, Object};
use crate::exact::Source;
#[cfg(feature = "exact")]
use crate::tess::{Shaded, Wires};
use narwhal_host_document as hd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const OBJECTS: usize = 2000;

/// OURS: only so that an open that never ends fails; no measure of speed. The counts below
/// tell whether work is done twice.
const HANGS: Duration = Duration::from_secs(600);

/// For each object of `a`, the threads that built its display meshes so far.
fn built(a: &App) -> Vec<Vec<String>> {
    let built = crate::tess::BUILT.lock().unwrap_or_else(|e| e.into_inner());
    let doc = &a.history.authority.as_ref().unwrap().doc;
    let ids = doc.object_ids();
    ids.iter()
        .map(|id| built.get(&id.0).cloned().unwrap_or_default())
        .collect()
}

/// Every object has got `times` meshes since `before`, each built on `thread`.
#[track_caller]
fn assert_built(a: &App, before: &[Vec<String>], times: usize, thread: &str) {
    let now = built(a);
    assert_eq!(now.len(), before.len());
    for (now, before) in now.iter().zip(before) {
        assert_eq!(now[before.len()..], vec![thread; times], "built on");
    }
}

/// The thread a test runs on, which is the event loop's.
fn event_loop() -> String {
    std::thread::current().name().unwrap().to_string()
}

/// A document of 2000 surfaces in a grid, seen from a view far from the one a window
/// starts with, saved with its layout. Also what was built for each object by then.
fn file_of_surfaces(name: &str, hidden: bool) -> (PathBuf, Vec<Vec<String>>) {
    let file = scratch(name);
    let mut a = app();
    let auth = a.history.authority.as_mut().unwrap();
    let layer = auth.doc.layers()[0].id;
    let objects: Vec<_> = (0..OBJECTS)
        .map(|k| {
            let (x, y) = ((k % 50) as f64 * 6.0, (k / 50) as f64 * 5.0);
            let corners = [
                [x, y, 0.0],
                [x, y + 3.0, 0.0],
                [x + 4.0, y, 0.0],
                [x + 4.0, y + 3.0, 1.0],
            ];
            let ends = [0.0, 3.0];
            let (order, count) = ([2, 2], [2, 2]);
            let bytes =
                hd::build::nurbs_surface(false, order, count, &corners.concat(), &ends, &ends);
            auth.doc.new_object(bytes.unwrap(), layer).unwrap()
        })
        .collect();
    let add = |t: &mut hd::Transaction| {
        objects
            .into_iter()
            .try_for_each(|o| t.add_object(o).map(|_| ()))
    };
    auth.step("Test", add).unwrap();
    a.refresh_display().unwrap();
    assert_eq!(a.scene.doc.objects.len(), OBJECTS);
    let brep = |o: &Object| matches!(o.geometry, Geometry::Brep { .. });
    assert!(a.scene.doc.objects.iter().all(brep), "surfaces");
    if hidden {
        typed(&mut a, "SelAll\nHide\n");
        assert_eq!(a.scene.doc.objects.len(), 0, "{}", last(&a));
    }
    for v in &mut a.scene.views {
        v.camera.zoom_extents([0.0; 3], [2.0, 2.0, 1.0]);
    }
    typed(&mut a, &format!("SaveAs {}\n", file.display()));
    assert!(file.is_file(), "{}", last(&a));
    let doc = &a.history.authority.as_ref().unwrap().doc;
    assert!(doc.viewport_layout().is_some(), "saved with its layout");
    (file, built(&a))
}

fn open(a: &mut App, file: &Path, on_a_thread: bool) {
    let start = Instant::now();
    a.async_open = on_a_thread;
    typed(a, &format!("Open {}\n", file.display()));
    while a.jobs_pending() {
        a.service_jobs();
        assert!(start.elapsed() < HANGS, "the open did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
    // What the next frame does.
    a.scene.refresh_wires();
    assert!(last(a).starts_with("Opened"), "{}", last(a));
}

#[test]
fn opening_2000_visible_objects_builds_each_display_once() {
    let (file, mut before) = file_of_surfaces("shown.3dm", false);
    // Read on its own thread, an Open builds all of the display there and nothing on the
    // event loop, which stays free.
    let reader = "narwhal-open".to_string();
    for (on_a_thread, thread) in [(false, event_loop()), (true, reader)] {
        let mut a = app();
        open(&mut a, &file, on_a_thread);
        assert_eq!(a.scene.doc.objects.len(), OBJECTS);
        assert_built(&a, &before, 1, &thread);
        // It is the display a rebuild for the restored views gives.
        let (points, triangles) = (a.scene.wires.points.clone(), a.scene.shaded.clone());
        a.scene.rebuild();
        assert_eq!(a.scene.wires.points, points);
        assert_eq!(a.scene.shaded.positions, triangles.positions);
        assert_eq!(a.scene.shaded.triangles, triangles.triangles);
        before = built(&a);
    }
    std::fs::remove_dir_all(file.parent().unwrap()).ok();
}

#[test]
fn hidden_objects_have_no_display_until_they_are_shown() {
    let (file, before) = file_of_surfaces("hidden.3dm", true);
    let mut a = app();
    open(&mut a, &file, false);
    assert_eq!(before.len(), OBJECTS);
    assert_built(&a, &before, 0, "");
    typed(&mut a, "Show\n");
    assert_eq!(a.scene.doc.objects.len(), OBJECTS, "{}", last(&a));
    assert_built(&a, &before, 1, &event_loop());
    std::fs::remove_dir_all(file.parent().unwrap()).ok();
}

/// Exact solids, also as members of a block instance: their scale needs the bounds of the
/// document, which come from the stored geometry and not from a first display.
#[test]
fn an_exact_solid_is_displayed_once() {
    let doc = solids(1);
    let scene = crate::Scene::new(Document::default(), 800.0, 600.0);
    let shown = crate::Scene::prepare_display(&doc, &scene.display_cameras());
    let of = |k: usize| {
        let built = crate::tess::BUILT.lock().unwrap_or_else(|e| e.into_inner());
        built.get(&doc.objects[k].id).map(Vec::len)
    };
    assert_eq!((of(0), of(1), of(2)), (Some(1), Some(1), None));
    drop(shown);
}

/// A sphere, a block instance with another and a point; `tag` keeps the ids of two tests
/// apart.
fn solids(tag: u8) -> Document {
    let solid = |r: u32| {
        let recipe = format!(r#"{{"kind":"sphere","radius":{r}}}"#);
        Geometry::Solid(Source::Recipe(recipe))
    };
    let object = |k: u8, geometry| Object {
        id: [tag, 1, 2, 4, 4, k, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9],
        color: [0; 4],
        geometry,
    };
    Document {
        objects: vec![
            object(1, solid(2)),
            object(2, Geometry::Instance(vec![(solid(3), [0; 4])])),
            object(3, Geometry::Point([9.0, 0.0, 0.0])),
        ],
        ..Default::default()
    }
}

/// What an Open built before #1244: a coarse display first, for the bounds of its meshes,
/// and then the one for the scale those bounds give.
#[cfg(feature = "exact")]
fn in_two_passes(doc: &Document, cameras: &[crate::camera::Camera]) -> (Shaded, Wires) {
    let mut exact = crate::exact::Cache::default();
    exact.update(doc, crate::BOOTSTRAP_UNITS_PER_PIXEL);
    let coarse = crate::tess::shade(doc, &exact, 0.0);
    let (lo, hi) = crate::tess::bounds(&coarse, &crate::tess::wires(doc, 0.0, &exact)).unwrap();
    let least = |a: f64, b: f64| a.min(b);
    let upp = cameras.iter();
    let upp = upp.map(|c| crate::exact::units_per_pixel(c, lo, hi));
    exact.update(doc, upp.fold(f64::INFINITY, least));
    let ppu = cameras.iter().map(|c| c.pixels_per_unit());
    let ppu = ppu.fold(0.0, f64::max);
    let shaded = crate::tess::shade(doc, &exact, crate::exact::TOLERANCE_PX / ppu);
    (shaded, crate::tess::wires(doc, ppu, &exact))
}

/// Exact solids, also inside a block instance, get the display they had before the first
/// pass went: their scale now comes from the bounds of the stored geometry.
#[cfg(feature = "exact")]
#[test]
fn exact_solids_are_displayed_as_in_two_passes() {
    let doc = solids(2);
    let (lo, hi) = ([-3.0; 3], [9.0, 3.0, 3.0]);
    let mut scene = crate::Scene::new(Document::default(), 800.0, 600.0);
    for near in [false, true] {
        if near {
            for v in &mut scene.views {
                v.camera.zoom_extents(lo, hi);
            }
        }
        let cameras = scene.display_cameras();
        let (shaded, wires) = in_two_passes(&doc, &cameras);
        let now = crate::Scene::prepare_display(&doc, &cameras);
        assert!(
            shaded.owner.contains(&0) && shaded.owner.contains(&1),
            "both"
        );
        assert_eq!(now.shaded.positions, shaded.positions, "near: {near}");
        assert_eq!(now.shaded.triangles, shaded.triangles, "near: {near}");
        assert_eq!(now.wires.points, wires.points, "near: {near}");
        assert_eq!(now.wires.offsets, wires.offsets, "near: {near}");
    }
    // Closer still, a perspective view's scale follows from how near the bounds are. The
    // meshes of the first pass lay inside the solids and so gave a slightly coarser one:
    // now it is that of the true bounds, and the display is never coarser than it was.
    let cameras = scene.display_cameras();
    let mut camera = *cameras.iter().find(|c| !c.parallel).unwrap();
    camera.distance = 8.5;
    let now = crate::Scene::prepare_display(&doc, &[camera]);
    let want = crate::exact::units_per_pixel(&camera, lo, hi);
    let got = now.exact.units_per_pixel();
    assert!((got / want - 1.0).abs() < 1e-3, "{got} {want}");
    let (shaded, _) = in_two_passes(&doc, &[camera]);
    assert!(now.shaded.positions.len() >= shaded.positions.len());
}

/// The bounds a solid's scale is taken from are those of all that is drawn.
#[test]
fn the_bounds_for_the_scale_need_no_display() {
    let line = |p| Geometry::Curve(crate::edit::line_curve([0.0; 3], p));
    let object = |k: u8, geometry| Object {
        id: [k; 16],
        color: [0; 4],
        geometry,
    };
    let mut doc = Document {
        objects: vec![object(1, line([8.0, -2.0, 1.0]))],
        ..Default::default()
    };
    let mut cache = crate::exact::Cache::default();
    assert_eq!(cache.measure(&doc), None, "only solids need them");
    let recipe = Source::Recipe(r#"{"kind":"sphere","radius":1}"#.into());
    doc.objects.push(object(2, Geometry::Solid(recipe)));
    let member = Geometry::Instance(vec![(line([0.0, 5.0, -3.0]), [0; 4])]);
    doc.objects.push(object(3, member));
    let (lo, hi) = cache.measure(&doc).unwrap();
    for (got, want) in [(lo, [0.0, -2.0, -3.0]), (hi, [8.0, 5.0, 1.0])] {
        for i in 0..3 {
            // The exact build adds the sphere itself.
            assert!((got[i] - want[i]).abs() <= 1.0 + 1e-6, "{got:?} {want:?}");
        }
    }
}
