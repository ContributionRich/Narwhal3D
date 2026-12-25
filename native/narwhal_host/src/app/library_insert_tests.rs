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
    typed(&mut a, "Cylinder\n7,-3,1\n2\n5\n");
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

fn last_object(a: &App) -> hd::Object {
    let doc = &a.history.authority.as_ref().unwrap().doc;
    doc.object(*doc.object_ids().last().unwrap())
        .unwrap()
        .clone()
}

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
