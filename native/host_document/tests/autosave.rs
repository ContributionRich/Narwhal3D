// SPDX-License-Identifier: GPL-3.0-or-later
//! Autosave: recovery copies on an interval without touching Undo, the dirty flag or the
//! path; a simulated crash leaves a recovery that reopens the work; a clean exit removes it.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::autosave::{pending_recoveries, Autosave};
use narwhal_host_document::testing::write_structures_fixture;
use narwhal_host_document::{Document, Id};
use std::time::{Duration, Instant};

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

#[test]
fn autosave_saves_on_interval_and_survives_a_simulated_crash() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("autosave");
    let src = s.file("part.3dm");
    write_structures_fixture(&src).unwrap();
    let dir = s.file("recovery");
    let mut doc = Document::open_3dm(&src).unwrap();
    let t0 = Instant::now();
    assert!(Autosave::new(&dir, &doc, Duration::ZERO).is_err(), "a zero interval is refused");
    let mut auto = Autosave::new(&dir, &doc, Duration::from_secs(60)).unwrap();
    assert!(!auto.tick(&mut doc, t0 + Duration::from_secs(120)).unwrap(), "nothing changed: no save");
    let mut tx = doc.begin("Rename");
    tx.set_object_name(oid(1), "Edited").unwrap();
    tx.commit();
    let undo = doc.undo_count();
    assert!(!auto.tick(&mut doc, t0 + Duration::from_secs(30)).unwrap(), "before the interval");
    assert!(auto.tick(&mut doc, t0 + Duration::from_secs(61)).unwrap());
    assert!(auto.file().exists());
    assert_eq!((doc.undo_count(), doc.is_modified(), doc.path()), (undo, true, Some(src.as_path())),
               "Undo, dirty flag and path untouched");
    assert!(!auto.tick(&mut doc, t0 + Duration::from_secs(500)).unwrap(), "unchanged since the last save");
    assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().path().to_string_lossy().ends_with(".tmp")));
    // the configured interval is the one used
    auto.set_interval(Duration::from_secs(1000)).unwrap();
    let mut tx = doc.begin("Rename");
    tx.set_object_name(oid(1), "Later").unwrap();
    tx.commit();
    assert!(!auto.tick(&mut doc, t0 + Duration::from_secs(900)).unwrap());
    assert!(auto.tick(&mut doc, t0 + Duration::from_secs(1062)).unwrap());
    doc.undo().unwrap();
    assert_eq!(doc.object(oid(1)).unwrap().attributes.name, "Edited", "Undo still works after autosave");
    // simulated crash: the session ends without finish()
    drop(auto);
    drop(doc);
    let pending = pending_recoveries(&dir).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].original.as_deref(), Some(src.as_path()));
    assert!(!pending[0].original_is_newer);
    let recovered = Document::open_recovery(&pending[0]).unwrap();
    assert_eq!(recovered.object(oid(1)).unwrap().attributes.name, "Later", "the last autosaved state");
    assert_eq!((recovered.path(), recovered.is_modified()), (Some(src.as_path()), true));
    // a clean exit removes the recovery
    let mut doc = recovered;
    let mut auto = Autosave::new(&dir, &doc, Duration::from_secs(1)).unwrap();
    assert_eq!(auto.file(), pending[0].file.as_path(), "the same document keeps its recovery file");
    auto.save_now(&mut doc).unwrap();
    auto.finish().unwrap();
    assert!(pending_recoveries(&dir).unwrap().is_empty());
}
