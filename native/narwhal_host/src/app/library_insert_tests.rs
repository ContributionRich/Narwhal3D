//! The Library drop places an asset on a WORKER: the UI thread runs no exact OCCT
//! measure (MEASURED kk: 470 ms of read + bounds + transform + measure froze the window and
//! starved the next orbit), and the committed object is the one the synchronous path made.
use super::super::tests::typed;
use super::*;
use crate::{document::Document, render::Mode, Scene};
use narwhal_host_document as hd;

fn app() -> App {
    let mut a = App::new(
        Scene::new(Document::default(), 10.0, 10.0),
        Mode::Shaded,
        800,
    );
    a.width = 1280;
    a.resize(1280, 800);
    a
}

/// A saved .narwhal holding one exact cylinder (an OCCT master) off the origin.
fn asset(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nw-lib-insert-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("part.narwhal");
    let mut a = app();
    typed(&mut a, "Cylinder\n7,-3,1\n400\n5\n");
    typed(&mut a, &format!("Save {}\n", file.display()));
    assert!(file.exists(), "{:?}", a.hud.cmd.transcript().last());
    file
}

fn listed(a: &mut App, file: &std::path::Path) {
    a.hud.chrome_state.library.assets = vec![LibraryAsset {
        id: "part".into(),
        name: "part".into(),
        category_id: "uncategorized".into(),
        source_file: file.display().to_string(),
        thumbnail: String::new(),
        image: None,
    }];
}

const PLANE: [[f64; 3]; 4] = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
const AT: [f64; 3] = [12.5, 4.0, 0.0];

fn wait_inserted(a: &mut App) {
    let t = std::time::Instant::now();
    while a.library_inserting() {
        assert!(t.elapsed().as_secs() < 60, "the worker never finished");
        std::thread::sleep(std::time::Duration::from_millis(5));
        a.library_jobs_poll();
    }
}

#[test]
fn the_drop_measures_nothing_on_the_ui_thread() {
    let file = asset("async");
    let mut a = app();
    a.async_open = true;
    listed(&mut a, &file);
    a.ensure_authority().unwrap();
    let undos = a.history.authority.as_ref().unwrap().doc.undo_count();
    let before = hd::measures_on_this_thread();
    a.library_place("part", Some((AT, PLANE)));
    assert_eq!(
        hd::measures_on_this_thread(),
        before,
        "the drop ran an exact OCCT measure on the UI thread"
    );
    assert!(
        a.library_inserting(),
        "{}",
        a.hud.chrome_state.library.status
    );
    assert_eq!(
        a.scene.doc.objects.len(),
        0,
        "nothing committed before the worker is done"
    );
    wait_inserted(&mut a);
    assert_eq!(
        hd::measures_on_this_thread(),
        before,
        "committing the placed object measured again on the UI thread"
    );
    assert_eq!(
        a.hud.chrome_state.library.status,
        "Inserted part (1 objects)"
    );
    assert_eq!(a.scene.doc.objects.len(), 1);
    let doc = &a.history.authority.as_ref().unwrap().doc;
    assert_eq!(doc.undo_count(), undos + 1, "ONE Undo step");
    // a job for a document since replaced is dropped, never inserted into the new one
    a.library_place("part", Some((AT, PLANE)));
    a.generation += 1;
    wait_inserted(&mut a);
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert!(a
        .hud
        .chrome_state
        .library
        .status
        .contains("was not inserted"));
}

#[test]
fn the_worker_places_exactly_what_the_synchronous_insert_placed() {
    same_as_synchronous(&asset("same"));
}

/// The real asset (kk: one exact solid, 227 edges, with a block table):
/// `NW_KK_FILE=<path> cargo test --features exact kk_inserts_the_same -- --ignored`.
#[test]
#[ignore]
fn kk_inserts_the_same() {
    let file = PathBuf::from(std::env::var_os("NW_KK_FILE").expect("NW_KK_FILE"));
    same_as_synchronous(&file);
}

fn same_as_synchronous(file: &std::path::Path) {
    let file = file.to_path_buf();
    let t = std::time::Instant::now();
    let mut sync = app();
    listed(&mut sync, &file);
    sync.library_place("part", Some((AT, PLANE)));
    let sync_ms = t.elapsed().as_secs_f64() * 1e3;
    assert!(
        sync.hud
            .chrome_state
            .library
            .status
            .starts_with("Inserted part"),
        "{}",
        sync.hud.chrome_state.library.status
    );
    let mut worker = app();
    worker.async_open = true;
    listed(&mut worker, &file);
    let t = std::time::Instant::now();
    let measures = hd::measures_on_this_thread();
    worker.library_place("part", Some((AT, PLANE)));
    let drop_ms = t.elapsed().as_secs_f64() * 1e3;
    wait_inserted(&mut worker);
    assert_eq!(
        hd::measures_on_this_thread(),
        measures,
        "placed on the worker, not here"
    );
    eprintln!("sync insert {sync_ms:.1} ms; worker drop handler {drop_ms:.2} ms");
    assert_eq!(
        worker.hud.chrome_state.library.status,
        sync.hud.chrome_state.library.status
    );
    let docs = |a: &App| a.history.authority.as_ref().unwrap().doc.object_ids().len();
    assert_eq!(
        docs(&sync),
        docs(&worker),
        "same number of document objects"
    );
    let ds = &sync.history.authority.as_ref().unwrap().doc;
    let dw = &worker.history.authority.as_ref().unwrap().doc;
    assert_eq!(
        ds.blocks().len(),
        dw.blocks().len(),
        "same block definitions"
    );
    for (is, iw) in ds.object_ids().iter().zip(dw.object_ids()) {
        let (s, w) = (ds.object(*is).unwrap(), dw.object(*iw).unwrap());
        compare(s, w);
    }
    assert_eq!(sync.scene.doc.objects.len(), worker.scene.doc.objects.len());
    same_display(&sync, &worker);
}

/// The display the worker tessellated is bit-for-bit the one the synchronous path made.
fn same_display(s: &App, w: &App) {
    let bits =
        |v: &[[f64; 3]]| -> Vec<[u64; 3]> { v.iter().map(|p| p.map(f64::to_bits)).collect() };
    let (ss, ws) = (&s.scene.shaded, &w.scene.shaded);
    assert!(!ss.triangles.is_empty(), "the asset shades");
    assert_eq!(bits(&ss.positions), bits(&ws.positions), "shaded positions");
    assert_eq!(bits(&ss.normals), bits(&ws.normals), "shaded normals");
    assert_eq!(ss.triangles, ws.triangles);
    assert_eq!(ss.owner, ws.owner);
    assert_eq!(ss.tint, ws.tint);
    let (sw, ww) = (&s.scene.wires, &w.scene.wires);
    assert_eq!(bits(&sw.points), bits(&ww.points), "wire points");
    assert_eq!(sw.offsets, ww.offsets);
    assert_eq!(sw.owner, ww.owner);
    assert_eq!(sw.tint, ww.tint);
    assert_eq!(sw.solid_edge, ww.solid_edge);
    for (os, ow) in s.scene.doc.objects.iter().zip(&w.scene.doc.objects) {
        assert_eq!(
            s.scene.exact.edges(&os.id),
            w.scene.exact.edges(&ow.id),
            "snap edges"
        );
        assert_eq!(
            s.scene.exact.get(&os.id),
            w.scene.exact.get(&ow.id),
            "exact display"
        );
        // the input can expose a scale mix-up: the same solid at another scale differs
        if let crate::document::Geometry::Solid(src) = &os.geometry {
            let upp = s.scene.exact_target_units_per_pixel();
            let coarse = crate::exact::tessellate("probe", src, upp * 4.0).unwrap();
            assert_ne!(
                s.scene.exact.get(&os.id),
                Some(&coarse),
                "a scale-blind asset"
            );
        }
    }
}

/// The commit (UI thread) tessellates no exact solid: the worker did, at the scale the
/// commit's display update uses (MEASURED kk: ~80 ms of scene rebuild on the UI thread
/// after the drop cost the first orbit ~5 frames).
#[test]
fn the_commit_tessellates_nothing_on_the_ui_thread() {
    let file = asset("tess");
    let mut a = app();
    a.async_open = true;
    listed(&mut a, &file);
    a.ensure_authority().unwrap();
    a.scene.rebuild();
    let before = crate::exact::tessellations_on_this_thread();
    a.library_place("part", Some((AT, PLANE)));
    wait_inserted(&mut a);
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert!(
        a.scene.exact.get(&a.scene.doc.objects[0].id).is_some(),
        "it displays"
    );
    assert!(
        !a.scene.exact.edges(&a.scene.doc.objects[0].id).is_empty(),
        "it snaps"
    );
    assert_eq!(
        crate::exact::tessellations_on_this_thread(),
        before,
        "the commit tessellated an exact solid on the UI thread"
    );
    // a second drop next to the first: only the new solid comes from the worker (the
    // display scale first settles to the first solid's bounds: a rescale re-tessellates
    // every solid, as any edit does)
    a.scene.rebuild();
    let before = crate::exact::tessellations_on_this_thread();
    a.library_place("part", Some(([-20.0, 0.0, 0.0], PLANE)));
    wait_inserted(&mut a);
    assert_eq!(a.scene.doc.objects.len(), 2);
    assert_eq!(crate::exact::tessellations_on_this_thread(), before);
}

fn compare(s: &hd::Object, w: &hd::Object) {
    assert_eq!(s.master.is_some(), w.master.is_some());
    if let (Some(sm), Some(wm)) = (&s.master, &w.master) {
        assert_eq!(sm.bintools, wm.bintools, "the moved master's exact bytes");
        assert_eq!(
            sm.summary, wm.summary,
            "the fresh OCCT measure of the moved master"
        );
        if s.attributes.mode != hd::MODE_BLOCK_MEMBER {
            let b = sm.summary["bounds"].as_array().unwrap();
            // placed with its bottom centre on AT (one object: its own box)
            let c = |i: usize| (b[i].as_f64().unwrap() + b[i + 3].as_f64().unwrap()) / 2.0;
            assert!(
                (c(0) - AT[0]).abs() < 1e-6 && (c(1) - AT[1]).abs() < 1e-6,
                "{b:?}"
            );
            assert!((b[2].as_f64().unwrap() - AT[2]).abs() < 1e-6, "{b:?}");
        }
    }
    let strings = |o: &hd::Object| {
        let mut v: Vec<_> = o
            .geometry
            .user_strings
            .iter()
            .filter(|(k, _)| k != hd::MASTER_KEY && k != hd::MASTER_DIGEST_KEY)
            .cloned()
            .collect();
        v.sort();
        v
    };
    assert_eq!(strings(s), strings(w), "recipe and representation strings");
    assert_eq!(s.geometry.class, w.geometry.class);
    assert_eq!(s.attributes.mode, w.attributes.mode);
    assert_eq!(
        s.geometry.instance.as_ref().map(|i| i.xform),
        w.geometry.instance.as_ref().map(|i| i.xform)
    );
}

/// The drawn Gumball's mean screen point (every visible pane), or None when none is drawn.
fn gumball_at(a: &mut App) -> Option<(f64, f64)> {
    a.sync();
    let segs = &a.hud.marks.gumball;
    let n = (2 * segs.len()) as f64;
    (n > 0.0).then(|| {
        let s = segs
            .iter()
            .flat_map(|(_, s)| s.iter())
            .fold((0.0, 0.0), |(x, y), p| (x + p.0, y + p.1));
        (s.0 / n, s.1 / n)
    })
}

/// The owner's report: after a Gumball move of a Library item (kk) the Gumball "bounces
/// around the screen". In a live session the release moves the exact solid on a worker;
/// meanwhile the Gumball must stay where the drag left it (not jump back to the unmoved
/// selection), and it must stay there, frame after frame, once the move commits.
#[test]
fn a_moved_library_item_keeps_its_gumball_where_the_drag_left_it() {
    let file = asset("gumball");
    let mut a = app();
    a.async_open = true;
    a.scene.tessellate_in_background().unwrap();
    a.background_exact = true;
    listed(&mut a, &file);
    a.library_place("part", Some((AT, PLANE)));
    wait_inserted(&mut a);
    a.scene.wait_exact();
    a.exact_arrived();
    a.scene.selected = vec![0];
    let start = gumball_at(&mut a).expect("the Gumball shows on the inserted item");
    let w = a.gumball_widget(a.scene.active).expect("gumball");
    let h = w
        .handles
        .iter()
        .find(|h| h.kind == narwhal_host_gumball::KIND_MOVE && h.axis == 0)
        .expect("move arrow");
    let line = &h.hot[0];
    let (x, y) = crate::snap::project(a.scene.camera(), line[line.len() / 2]).unwrap();
    a.press_with(x, y, false, false);
    for k in 1..=10 {
        a.cursor(x + 6.0 * k as f64, y);
    }
    let dragged = gumball_at(&mut a).expect("drawn while dragged");
    assert!(
        (dragged.0 - start.0).abs() > 20.0,
        "{start:?} -> {dragged:?}"
    );
    a.release(x + 60.0, y);
    let close = |p: Option<(f64, f64)>, what: &str| {
        let p = p.unwrap_or_else(|| panic!("{what}: no Gumball drawn"));
        assert!(
            (p.0 - dragged.0).abs() < 1.0 && (p.1 - dragged.1).abs() < 1.0,
            "{what}: the Gumball jumped from {dragged:?} to {p:?}"
        );
    };
    let t = std::time::Instant::now();
    let mut during = 0;
    while a.exact_job_running() {
        assert!(t.elapsed().as_secs() < 60, "the move never finished");
        close(gumball_at(&mut a), "while the worker moves it");
        during += 1;
        std::thread::sleep(std::time::Duration::from_millis(2));
        a.exact_jobs_poll();
    }
    assert!(during > 0, "the move ran on its worker");
    for frame in 0..20 {
        a.exact_arrived();
        a.frame_boxes_poll();
        close(
            gumball_at(&mut a),
            &format!("frame {frame} after the commit"),
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    a.scene.wait_exact();
    a.exact_arrived();
    close(gumball_at(&mut a), "once the display settled");
}
