// SPDX-License-Identifier: GPL-3.0-or-later
//! Autosave: the app's AutoSave settings and file names; recovery copies written on a worker
//! thread without touching Undo, the dirty flag or the path; a simulated crash leaves a
//! recovery that reopens the work; a clean exit removes it; tick stays fast on a large file.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::autosave::{
    pending_recoveries, recovery_file, Autosave, AutosaveSettings,
};
use narwhal_host_document::testing::{write_fixture, write_structures_fixture};
use narwhal_host_document::{Document, Id};
use std::time::{Duration, Instant, SystemTime};

fn oid(tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[15] = tag;
    Id(b)
}

#[test]
fn settings_follow_the_apps_autosave_options() {
    let s = Scratch::new("autosave-settings");
    let data = s.file("data");
    let prefs = s.file("preferences.json");
    let none = AutosaveSettings::resolve(None, &data, None);
    assert_eq!(
        (none.minutes, none.folder.clone()),
        (20.0, data.join("autosave")),
        "the app's default and folder"
    );
    std::fs::write(&prefs, r#"{"autosave_minutes": 7, "recent_limit": 10}"#).unwrap();
    assert_eq!(
        AutosaveSettings::resolve(Some(&prefs), &data, None).minutes,
        7.0
    );
    assert_eq!(
        AutosaveSettings::resolve(Some(&prefs), &data, Some("3")).minutes,
        3.0,
        "the environment wins, as in the app"
    );
    std::fs::write(&prefs, r#"{"autosave_minutes": "7"}"#).unwrap();
    assert_eq!(
        AutosaveSettings::resolve(Some(&prefs), &data, None).minutes,
        20.0,
        "a wrong type is the default"
    );
    std::fs::write(&prefs, r#"{"autosave_minutes": 0}"#).unwrap();
    let off = AutosaveSettings::resolve(Some(&prefs), &data, None);
    assert!(
        !off.enabled() && off.interval().is_none(),
        "0 minutes is off"
    );
    // the app's file names
}

#[test]
fn file_names_follow_the_app_with_a_local_time_stamp() {
    if !require_opennurbs() {
        return;
    }
    let data = std::path::PathBuf::from("/r");
    assert_eq!(
        recovery_file(
            &data,
            Some(std::path::Path::new("/w/Part.3dm")),
            SystemTime::now()
        )
        .unwrap(),
        data.join("Part_autosave.narwhal")
    );
    let secs = 1_766_000_000u64;
    let t = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
    // the local wall clock, as the app's datetime.now().strftime("%Y%m%d-%H%M%S")
    let local = std::process::Command::new("date")
        .args([format!("-d@{secs}"), "+%Y%m%d-%H%M%S".into()])
        .output()
        .unwrap();
    let local = String::from_utf8(local.stdout).unwrap().trim().to_owned();
    assert_eq!(
        recovery_file(&data, None, t).unwrap(),
        data.join(format!("Untitled_autosave_{local}.narwhal"))
    );
}

fn settings(dir: &std::path::Path, minutes: f64) -> AutosaveSettings {
    AutosaveSettings {
        minutes,
        folder: dir.to_path_buf(),
        keep: narwhal_host_document::autosave::KEEP,
    }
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
    let mut off = Autosave::new(settings(&dir, 0.0), &doc).unwrap();
    let mut auto = Autosave::new(settings(&dir, 1.0), &doc).unwrap();
    assert_eq!(auto.file(), dir.join("part_autosave.narwhal"));
    assert!(
        !auto.tick(&doc, t0 + Duration::from_secs(120)).unwrap(),
        "nothing changed: no save"
    );
    let mut tx = doc.begin("Rename");
    tx.set_object_name(oid(1), "Edited").unwrap();
    tx.commit();
    assert!(
        !off.tick(&doc, t0 + Duration::from_secs(9999)).unwrap(),
        "autosave off never saves"
    );
    let undo = doc.undo_count();
    assert!(
        !auto.tick(&doc, t0 + Duration::from_secs(30)).unwrap(),
        "before the interval"
    );
    assert!(auto.tick(&doc, t0 + Duration::from_secs(61)).unwrap());
    auto.wait().unwrap();
    assert!(auto.file().exists());
    assert_eq!(
        (doc.undo_count(), doc.is_modified(), doc.path()),
        (undo, true, Some(src.as_path())),
        "Undo, dirty flag and path untouched"
    );
    assert!(
        !auto.tick(&doc, t0 + Duration::from_secs(500)).unwrap(),
        "unchanged since the last save"
    );
    assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e
        .unwrap()
        .path()
        .to_string_lossy()
        .ends_with(".tmp")));
    // a changed interval is the one used
    auto.set_minutes(1000.0 / 60.0).unwrap();
    let mut tx = doc.begin("Rename");
    tx.set_object_name(oid(1), "Later").unwrap();
    tx.commit();
    assert!(!auto.tick(&doc, t0 + Duration::from_secs(900)).unwrap());
    assert!(auto.tick(&doc, t0 + Duration::from_secs(1062)).unwrap());
    // the document keeps changing while the worker writes; the copy is the tick's state
    let mut tx = doc.begin("Rename");
    tx.set_object_name(oid(1), "After the snapshot").unwrap();
    tx.commit();
    auto.wait().unwrap();
    doc.undo().unwrap();
    assert_eq!(
        doc.object(oid(1)).unwrap().attributes.name,
        "Later",
        "Undo still works after autosave"
    );
    // simulated crash: the session ends without finish()
    drop(auto);
    drop(off);
    drop(doc);
    let pending = pending_recoveries(&dir).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].original.as_deref(), Some(src.as_path()));
    assert!(!pending[0].original_is_newer);
    let recovered = Document::open_recovery(&pending[0]).unwrap();
    assert_eq!(
        recovered.object(oid(1)).unwrap().attributes.name,
        "Later",
        "the state the tick snapshotted"
    );
    assert_eq!(
        (recovered.path(), recovered.is_modified()),
        (Some(src.as_path()), true)
    );
    // a clean exit removes the recovery
    let doc = recovered;
    let mut auto = Autosave::new(settings(&dir, 1.0), &doc).unwrap();
    assert_eq!(
        auto.file(),
        pending[0].file.as_path(),
        "the same document keeps its recovery file"
    );
    auto.save_now(&doc).unwrap();
    auto.finish().unwrap();
    assert!(pending_recoveries(&dir).unwrap().is_empty());
}

#[test]
fn tick_returns_quickly_on_a_large_document() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("autosave-large");
    let src = s.file("f.3dm");
    write_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let mut tx = doc.begin("Many");
    tx.delete_object(oid(5)).unwrap(); // a stand-in without its master cannot be saved as .narwhal
    for _ in 0..400 {
        for tag in [2u8, 3, 4, 6, 8] {
            let o = tx.document().duplicate_object(oid(tag)).unwrap();
            tx.add_object(o).unwrap();
        }
    }
    tx.commit();
    let dir = s.file("recovery");
    let mut sync = Autosave::new(settings(&s.file("sync"), 1.0), &doc).unwrap();
    let t = Instant::now();
    sync.save_now(&doc).unwrap();
    let full = t.elapsed();
    let mut auto = Autosave::new(settings(&dir, 1.0), &doc).unwrap();
    let mut tx = doc.begin("Rename");
    tx.set_object_name(oid(1), "x").unwrap();
    tx.commit();
    let t = Instant::now();
    assert!(auto
        .tick(&doc, Instant::now() + Duration::from_secs(61))
        .unwrap());
    let tick = t.elapsed();
    assert!(auto.busy() || auto.file().exists());
    auto.wait().unwrap();
    assert!(auto.file().exists());
    eprintln!("full save {full:?}, tick {tick:?}");
    assert!(
        tick * 4 < full,
        "the tick only snapshots: {tick:?} vs a full save {full:?}"
    );
}

#[test]
fn failed_background_write_retries_unchanged_revision_after_repair() {
    assert!(narwhal_host_document::opennurbs_available());
    let s = Scratch::new("autosave-retry");
    let src = s.file("part.3dm");
    write_structures_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let dir = s.file("recovery");
    let mut auto = Autosave::new(settings(&dir, 1.0), &doc).unwrap();
    let mut tx = doc.begin("Rename");
    tx.set_object_name(oid(1), "Retry this exact revision")
        .unwrap();
    tx.commit();
    let archive = doc.geometry_archive(oid(1)).unwrap();
    let history = doc.undo_count();
    // A real filesystem failure, independent of privilege/permission handling.
    std::fs::remove_dir(&dir).unwrap();
    std::fs::write(&dir, b"not a directory").unwrap();
    let now = Instant::now() + Duration::from_secs(61);
    assert!(auto.tick(&doc, now).unwrap());
    assert!(auto.wait().is_err());
    std::fs::remove_file(&dir).unwrap();
    std::fs::create_dir(&dir).unwrap();
    assert!(
        auto.tick(&doc, now + Duration::from_secs(61)).unwrap(),
        "failed writes must not acknowledge this revision"
    );
    auto.wait().unwrap();
    let recovered = Document::open_recovery(&pending_recoveries(&dir).unwrap()[0]).unwrap();
    assert_eq!(recovered.geometry_archive(oid(1)).unwrap(), archive);
    assert_eq!(
        recovered.object(oid(1)).unwrap().attributes.name,
        "Retry this exact revision"
    );
    assert_eq!(doc.undo_count(), history);
    assert!(doc.is_modified());
    doc.undo().unwrap();
    doc.redo().unwrap();
    assert_eq!(doc.geometry_archive(oid(1)).unwrap(), archive);
    auto.finish().unwrap();
}

#[test]
fn failed_publication_preserves_previous_recovery_and_reports_reaped_failure() {
    assert!(narwhal_host_document::opennurbs_available());
    let s = Scratch::new("autosave-publication");
    let src = s.file("part.3dm");
    write_structures_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let dir = s.file("recovery");
    let mut auto = Autosave::new(settings(&dir, 1.0), &doc).unwrap();
    auto.save_now(&doc).unwrap();
    let previous = std::fs::read(auto.file()).unwrap();
    let mut origin = auto.file().as_os_str().to_owned();
    origin.push(".origin");
    let origin = std::path::PathBuf::from(origin);
    std::fs::remove_file(&origin).unwrap();
    std::fs::create_dir(&origin).unwrap();
    let mut tx = doc.begin("Rename");
    tx.set_object_name(oid(1), "After failure").unwrap();
    tx.commit();
    let now = Instant::now() + Duration::from_secs(61);
    assert!(auto.tick(&doc, now).unwrap());
    let deadline = Instant::now() + Duration::from_secs(10);
    while auto.busy() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(auto.tick(&doc, now + Duration::from_secs(61)).is_err());
    assert_eq!(std::fs::read(auto.file()).unwrap(), previous);
    std::fs::remove_dir(&origin).unwrap();
    assert!(auto.tick(&doc, now + Duration::from_secs(122)).unwrap());
    auto.wait().unwrap();
    let recovered = Document::open_recovery(&pending_recoveries(&dir).unwrap()[0]).unwrap();
    assert_eq!(
        recovered.object(oid(1)).unwrap().attributes.name,
        "After failure"
    );
    assert_eq!(doc.undo_count(), 1);
    auto.finish().unwrap();
}

/// Observe the actual Linux file/directory sync boundary in an isolated process.
#[cfg(target_os = "linux")]
#[test]
fn recovery_publication_syncs_final_directory_and_propagates_sync_errors() {
    if let Some(folder) = std::env::var_os("NARWHAL_SYNC_FOLDER") {
        let folder = std::path::PathBuf::from(folder);
        let src = folder.parent().unwrap().join("sync-part.3dm");
        write_structures_fixture(&src).unwrap();
        let doc = Document::open_3dm(&src).unwrap();
        let mut auto = Autosave::new(settings(&folder, 1.0), &doc).unwrap();
        let result = auto.save_now(&doc);
        if std::env::var_os("NARWHAL_SYNC_FAIL_DIRECTORY").is_some() {
            assert!(
                result.is_err(),
                "directory fsync failure must reach the caller"
            );
        } else {
            result.unwrap();
            let recovered =
                Document::open_recovery(&pending_recoveries(&folder).unwrap()[0]).unwrap();
            assert_eq!(
                recovered.object(oid(1)).unwrap().attributes,
                doc.object(oid(1)).unwrap().attributes
            );
        }
        return;
    }
    let s = Scratch::new("autosave-sync");
    let library = s.file("sync.so");
    let compiled = std::process::Command::new("rustc")
        .args(["--edition=2021", "--crate-type=cdylib", "-C", "debuginfo=0"])
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/autosave_sync.rs"),
        )
        .arg("-o")
        .arg(&library)
        .status()
        .unwrap();
    assert!(compiled.success());
    for fail in [false, true] {
        let folder = s.file(if fail { "failure" } else { "success" });
        std::fs::create_dir(&folder).unwrap();
        let log = s.file(if fail { "failure.log" } else { "success.log" });
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "recovery_publication_syncs_final_directory_and_propagates_sync_errors",
                "--nocapture",
            ])
            .env("LD_PRELOAD", &library)
            .env("NARWHAL_SYNC_FOLDER", &folder)
            .env("NARWHAL_SYNC_LOG", &log);
        if fail {
            child.env("NARWHAL_SYNC_FAIL_DIRECTORY", "1");
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let events = std::fs::read_to_string(log).unwrap();
        let paths: Vec<_> = events.lines().collect();
        assert!(paths[0].ends_with(".origin"), "{events}");
        assert!(
            paths.iter().any(|p| p.contains(".narwhal-document-core.")),
            "container data fsync: {events}"
        );
        assert_eq!(
            paths.last().copied(),
            folder.to_str(),
            "sync must follow FINAL publication: {events}"
        );
    }
}
