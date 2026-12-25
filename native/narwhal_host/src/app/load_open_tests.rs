// SPDX-License-Identifier: GPL-3.0-or-later
//! #1310: Open through the load payload executor and the owned-document hydration
//! service, compared with today's direct reader.
use super::tests::{app, last, typed};
use super::*;
use crate::load_open;
use narwhal_host_document as hd;
use std::path::{Path, PathBuf};

pub(super) fn scratch(name: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("nw-1310-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

pub(super) fn public_fixture(name: &str) -> PathBuf {
    std::fs::canonicalize(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../host_document/tests/fixtures")
            .join(name),
    )
    .unwrap()
}

fn last_stage() -> PathBuf {
    load_open::LAST_STAGE
        .with(|s| s.borrow().clone())
        .expect("an Open ran on this thread")
}

fn stage_files(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|r| {
            r.filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.path().extension().is_some_and(|x| x == "stage"))
            })
            .count()
        })
        .unwrap_or(0)
}

/// One object's [`fingerprint`]: id, class, geometry bytes, master SHA-256.
type Print = (hd::Id, String, Vec<u8>, Option<[u8; 32]>);

/// What a loaded document is, exactly: per object, id, openNURBS class, the stored
/// geometry bytes, and the master's SHA-256 where there is one.
fn fingerprint(d: &hd::Document) -> Vec<Print> {
    d.object_ids()
        .iter()
        .map(|&id| {
            let o = d.object(id).unwrap();
            (
                id,
                o.geometry.class.clone(),
                d.geometry_archive(id).unwrap().to_vec(),
                o.master.as_ref().map(|m| m.sha256),
            )
        })
        .collect()
}

fn authority(a: &App) -> &hd::Document {
    &a.history
        .authority
        .as_ref()
        .expect("an opened document")
        .doc
}

fn assert_same_as_direct(file: &Path) {
    let (direct, shown, _) = crate::authority::Authority::open_reported(file).unwrap();
    let mut a = app();
    typed(&mut a, &format!("Open {}\n", file.display()));
    assert!(last(&a).starts_with("Opened"), "{}", last(&a));
    let d = authority(&a);
    let want = fingerprint(&direct.doc);
    assert!(!want.is_empty(), "the fixture has objects");
    assert_eq!(fingerprint(d), want, "executor Open == direct reader");
    assert_eq!(a.scene.doc.objects.len(), shown.objects.len());
    // MEASURED file_commands.OpenCmd._open: a .3dm opens as a new Untitled model whose
    // first Save proposes <stem>.narwhal; the stage file is never the document's path.
    assert_eq!(d.path(), None, "a .3dm opens Untitled");
    assert_eq!(
        a.history.authority.as_ref().unwrap().suggested.as_deref(),
        Some(file.with_extension("narwhal").as_path())
    );
    assert!(!d.is_modified() && !d.can_undo(), "Open is not an edit");
    assert_eq!(a.generation, 1);
}

#[test]
fn open_public_curves_fixture_matches_the_direct_reader() {
    assert_same_as_direct(&public_fixture("dxf_export/curves.3dm"));
}

#[test]
fn open_solids_fixture_matches_the_direct_reader() {
    let file = scratch("solids.3dm");
    hd::testing::write_fixture(&file).unwrap();
    assert_same_as_direct(&file);
}

#[test]
fn open_leaves_no_stage_file() {
    let file = public_fixture("dxf_export/curves.3dm");
    let mut a = app();
    typed(&mut a, &format!("Open {}\n", file.display()));
    assert!(last(&a).starts_with("Opened"), "{}", last(&a));
    assert!(!last_stage().exists(), "no stage file or directory remains");
}

/// A staged copy whose bytes do not match the `take` reply is refused before reading.
#[test]
fn checksum_mismatch_is_refused() {
    let file = public_fixture("dxf_export/curves.3dm");
    let stage = scratch("copy.stage");
    std::fs::copy(&file, &stage).unwrap();
    let len = std::fs::metadata(&stage).unwrap().len();
    let good = narwhal_document_core::sha256::digest(&std::fs::read(&stage).unwrap());
    let rev = app().load_revision();
    assert!(load_open::hydrate(&stage, &file, len, &good, rev).is_ok());
    let mut bad = good;
    bad[0] ^= 1;
    let e = load_open::hydrate(&stage, &file, len, &bad, rev)
        .err()
        .unwrap();
    assert!(e.contains("checksum"), "{e}");
    let e = load_open::hydrate(&stage, &file, len + 1, &good, rev)
        .err()
        .unwrap();
    assert!(e.contains("expected"), "{e}");
}

/// An edit between request and commit (revision bump) refuses the commit; the document,
/// its history and the revision are unchanged, and no stage file remains.
#[test]
fn stale_revision_refuses_commit_and_changes_nothing() {
    let first = scratch("first.3dm");
    hd::testing::write_fixture(&first).unwrap();
    let mut a = app();
    typed(&mut a, &format!("Open {}\n", first.display()));
    assert!(last(&a).starts_with("Opened"), "{}", last(&a));

    let stage = load_open::stage_dir().unwrap();
    let file = public_fixture("dxf_export/curves.3dm");
    let pending = load_open::submit(&file, &stage, a.load_revision()).unwrap();
    let before_rev = a.load_revision();
    // An edit lands while the file is loading.
    let line = crate::edit::line_curve([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    a.history
        .add(&mut a.scene.doc, crate::document::Geometry::Curve(line))
        .unwrap();
    let edited = a.load_revision();
    assert_ne!(edited, before_rev);
    let ids = authority(&a).object_ids().to_vec();
    // The executor's own guard refuses the take ...
    let e = pending.finish(a.load_revision()).err().unwrap();
    assert!(e.contains("changed"), "{e}");
    assert_eq!(stage_files(&stage), 0);
    assert!(!stage.exists(), "the stage directory is removed");
    // ... and commit refuses a hydrated payload requested before the edit.
    let staged = scratch("again.stage");
    std::fs::copy(&file, &staged).unwrap();
    let bytes = std::fs::read(&staged).unwrap();
    let h = load_open::hydrate(
        &staged,
        &file,
        bytes.len() as u64,
        &narwhal_document_core::sha256::digest(&bytes),
        before_rev,
    )
    .unwrap();
    let e = a.commit_loaded(h).err().unwrap();
    assert!(e.contains("changed"), "{e}");
    assert_eq!(a.load_revision(), edited);
    assert_eq!(authority(&a).object_ids(), &ids[..]);
    assert_eq!(
        a.history.authority.as_ref().unwrap().suggested.as_deref(),
        Some(first.with_extension("narwhal").as_path()),
        "still the first document"
    );
    assert!(authority(&a).can_undo(), "the edit's Undo step survives");
}

/// A payload that is not a readable document fails and leaves the document unchanged.
#[test]
fn unreadable_payload_leaves_document_unchanged() {
    let first = scratch("first.3dm");
    hd::testing::write_fixture(&first).unwrap();
    let mut a = app();
    typed(&mut a, &format!("Open {}\n", first.display()));
    let before = (a.load_revision(), fingerprint(authority(&a)));
    let junk = scratch("junk.3dm");
    std::fs::write(&junk, b"not a model").unwrap();
    typed(&mut a, &format!("Open {}\n", junk.display()));
    assert!(!last(&a).starts_with("Opened"), "{}", last(&a));
    assert_eq!((a.load_revision(), fingerprint(authority(&a))), before);
    let missing = scratch("missing.3dm");
    typed(&mut a, &format!("Open {}\n", missing.display()));
    assert!(!last(&a).starts_with("Opened"), "{}", last(&a));
    assert_eq!((a.load_revision(), fingerprint(authority(&a))), before);
    assert!(!last_stage().exists(), "no stage file or directory remains");
}

/// Recipe solids reopen with the same exact masters (SHA-256) as the direct reader.
#[cfg(feature = "exact")]
#[test]
fn recipe_masters_match_the_direct_reader() {
    let mut a = app();
    let recipe = r#"{"kind":"fillet","size":1.0,"a":{"kind":"box","dx":10,"dy":8,"dz":6}}"#;
    let solid = crate::document::Geometry::Solid(crate::exact::Source::Recipe(recipe.into()));
    a.history.add(&mut a.scene.doc, solid).unwrap();
    let file = scratch("fillet.3dm");
    typed(&mut a, &format!("Save {}\n", file.display()));
    // RT-07: a .3dm is always an interchange copy.
    assert!(last(&a).starts_with("Exported"), "{}", last(&a));
    let (direct, _, _) = crate::authority::Authority::open_reported(&file).unwrap();
    assert!(
        fingerprint(&direct.doc)[0].3.is_some(),
        "the direct reader rebuilt a master"
    );
    assert_same_as_direct(&file);
}

/// #1614: a plain surface in a .3dm gets an exact master at Open, and the opened
/// model saves as .narwhal (it refused: "has an exact master but declares None"); the
/// package reopens and saves again.
#[cfg(feature = "exact")]
#[test]
fn an_opened_plain_surface_saves_as_narwhal() {
    let mut a = app();
    typed(&mut a, "Plane\n0,0,0\n4,3,0\n");
    let file = scratch("plain_surface.3dm");
    typed(&mut a, &format!("Save {}\n", file.display()));
    assert!(last(&a).starts_with("Exported"), "{}", last(&a));
    let mut b = app();
    typed(&mut b, &format!("Open {}\n", file.display()));
    assert!(last(&b).starts_with("Opened"), "{}", last(&b));
    assert!(
        fingerprint(authority(&b))[0].3.is_some(),
        "Open adopted an exact master for the surface"
    );
    let package = scratch("plain_surface.narwhal");
    typed(&mut b, &format!("Save {}\n", package.display()));
    assert!(last(&b).starts_with("Saved"), "{}", last(&b));
    let mut c = app();
    typed(&mut c, &format!("Open {}\n", package.display()));
    assert!(last(&c).starts_with("Opened"), "{}", last(&c));
    let again = scratch("plain_surface_again.narwhal");
    typed(&mut c, &format!("Save {}\n", again.display()));
    assert!(last(&c).starts_with("Saved"), "{}", last(&c));
}

/// Parity pair files/open_fixture 02-opened: today's Open draws the file and keeps
/// every view's camera (its Top view clips the fixture's sphere); the native Open drew
/// nothing.
#[test]
fn open_draws_the_file_and_keeps_the_cameras() {
    let file = scratch("drawn.3dm");
    hd::testing::write_fixture(&file).unwrap();
    let mut a = app();
    let before: Vec<_> = a
        .scene
        .views
        .iter()
        .map(|v| (v.camera.target, v.camera.distance, v.camera.rotation))
        .collect();
    typed(&mut a, &format!("Open {}\n", file.display()));
    assert!(last(&a).starts_with("Opened"), "{}", last(&a));
    assert!(
        crate::tess::bounds(&a.scene.shaded, &a.scene.wires).is_some(),
        "the opened objects are tessellated for display"
    );
    let after: Vec<_> = a
        .scene
        .views
        .iter()
        .map(|v| (v.camera.target, v.camera.distance, v.camera.rotation))
        .collect();
    assert_eq!(
        after, before,
        "Open does not zoom (today's Open keeps the cameras)"
    );
    assert!(a.scene.upload_dirty, "the new display is uploaded");
}

/// A file whose object names layer index -1 (written by rhino3dm, `ObjectAttributes`
/// LayerIndex = -1): today's Open shows it; the native host refused the whole file.
/// It opens, with that object on the file's default (first) layer.
#[test]
fn object_on_layer_minus_one_opens_on_the_default_layer() {
    let file = public_fixture("open_parity/layer_minus1.3dm");
    let mut a = app();
    typed(&mut a, &format!("Open {}\n", file.display()));
    assert!(last(&a).starts_with("Opened"), "{}", last(&a));
    assert_eq!(a.scene.doc.objects.len(), 2);
    let d = authority(&a);
    let names: Vec<String> = d
        .object_ids()
        .iter()
        .map(|&id| {
            let l = d.object(id).unwrap().attributes.layer;
            d.layer(l).unwrap().name.clone()
        })
        .collect();
    assert_eq!(names, ["Default", "Second"]);
}

/// Unreadable .3dm input with an empty openNURBS error log must return an
/// error, not crash: `log_string(ON_String(text).Array())` saw a null pointer
/// on macOS (SIGSEGV in strlen) before the null guard in cpp/hostdoc.cpp.
/// Guarded on the openNURBS glue so it exercises the native reader.
#[cfg(has_opennurbs)]
#[test]
fn unreadable_3dm_with_empty_log_reports_error_without_crashing() {
    let path = scratch("empty-log-junk.3dm");
    std::fs::write(&path, b"not a model").unwrap();
    let err = narwhal_host_document::Document::open_3dm(&path)
        .err()
        .expect("junk .3dm must be refused")
        .to_string();
    assert!(
        err.contains("openNURBS cannot read the file"),
        "unexpected error: {err}"
    );
}
