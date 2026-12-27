// SPDX-License-Identifier: GPL-3.0-or-later
//! Opening and saving a large .3dm (#1263): the time against the necessary work, measured
//! on the same machine in the same run, and what a save writes. The document is the one of
//! `cargo bench --bench open_save`, smaller.
use crate::load_open::{submit, Revision};
use narwhal_host_document as hd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[path = "../../benches/open_save/fixture.rs"]
mod fixture;

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("nw-1263-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn time<T>(best: &mut Duration, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let out = f();
    *best = (*best).min(t.elapsed());
    out
}

/// The best time of `run` is at most 20% over the best of `calibration`. They take turns,
/// up to 12 times, so a busy machine slows both.
fn at_most_a_fifth_over(what: &str, mut calibration: impl FnMut(), mut run: impl FnMut()) {
    let (mut needed, mut taken) = (Duration::MAX, Duration::MAX);
    for turn in 0..12 {
        time(&mut needed, &mut calibration);
        time(&mut taken, &mut run);
        if turn >= 2 && taken <= needed.mul_f64(1.2) {
            println!("{what}: {taken:?}, calibration {needed:?}");
            return;
        }
    }
    panic!("{what} takes {taken:?}, more than 1.2 times the necessary {needed:?}");
}

#[test]
fn saving_a_large_document_takes_no_longer_than_its_bytes_need() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Folder::new("save");
    let (file, plain) = (f.0.join("save.3dm"), f.0.join("plain.3dm"));
    let mut doc = fixture::document(1000);
    let bytes = hd::testing::save_bytes(&doc, &file).unwrap();
    doc.save_3dm_copy(&file).unwrap();
    assert_eq!(std::fs::metadata(&file).unwrap().len(), bytes.len() as u64);
    let other = fixture::document(1000);
    at_most_a_fifth_over(
        "save",
        || {
            use std::io::Write;
            let mut out = std::fs::File::create(&plain).unwrap();
            out.write_all(&hd::testing::save_bytes(&other, &plain).unwrap())
                .unwrap();
            out.sync_all().unwrap();
        },
        || doc.save_3dm_copy(&file).unwrap(),
    );
}

#[test]
fn opening_a_large_document_takes_no_longer_than_its_parts() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Folder::new("open");
    let file = f.0.join("open.3dm");
    let mut doc = fixture::document(1000);
    doc.save_3dm(&file).unwrap();
    let shown = crate::authority::display_cache(&doc).unwrap().objects.len();
    assert!(shown > 900);
    let now = Revision {
        generation: 0,
        document: 0,
        objects: 0,
    };
    let staged = || submit(&file, &crate::load_open::stage_dir().unwrap(), now).unwrap();
    at_most_a_fifth_over(
        "open",
        || {
            // The checked copy, then each step once.
            let count = staged().finish_with(now, |stage| {
                let mut doc = hd::Document::open_3dm(stage).unwrap();
                doc.assign_app_names();
                if cfg!(feature = "exact") {
                    doc.adopt_exact_masters();
                }
                Ok(crate::authority::display_cache(&doc)?.objects.len())
            });
            assert_eq!(count, Ok(shown));
        },
        || {
            let opened = staged().finish(now).unwrap();
            assert_eq!(opened.shown.objects.len(), shown);
        },
    );
}

#[test]
fn a_large_document_is_the_same_after_save_and_reopen() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Folder::new("same");
    let [first, second, plain] = ["first.3dm", "second.3dm", "plain.3dm"].map(|n| f.0.join(n));
    let mut doc = fixture::document(1000);
    doc.save_3dm(&first).unwrap();
    let mut back = hd::Document::open_3dm(&first).unwrap();
    assert_eq!(back.object_ids(), doc.object_ids());
    for id in doc.object_ids() {
        // Byte for byte the exact geometry: every control point, knot, trim and vertex.
        assert_eq!(
            back.geometry_archive(*id).unwrap(),
            doc.geometry_archive(*id).unwrap()
        );
    }
    // A save of the opened file holds what openNURBS writes itself to a file.
    back.save_3dm(&second).unwrap();
    hd::testing::reference_resave(&first, &plain).unwrap();
    let records = |p| hd::testing::records(p).unwrap();
    assert!(records(&second) == records(&plain));
    assert!(records(&second).tables == records(&first).tables);
    let len = |p| std::fs::metadata(p).unwrap().len();
    assert!(len(&second).abs_diff(len(&plain)) < 64);
}

#[test]
fn a_save_that_cannot_be_written_says_so() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Folder::new("refused");
    let mut doc = fixture::document(100);
    let e = doc
        .save_3dm_copy(&f.0.join("missing").join("a.3dm"))
        .unwrap_err();
    assert!(
        e.message().contains("cannot be opened for writing"),
        "{e:?}"
    );
}

/// A save that fails partway, as on a full disk, leaves the last good file and nothing else.
#[test]
fn a_save_that_fails_partway_leaves_the_file_as_it_was() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Folder::new("partway");
    let file = f.0.join("good.3dm");
    let mut doc = fixture::document(100);
    doc.save_3dm(&file).unwrap();
    let good = std::fs::read(&file).unwrap();
    let names = || -> Vec<_> {
        let all = std::fs::read_dir(&f.0).unwrap();
        all.map(|e| e.unwrap().file_name()).collect()
    };
    let mut changed = fixture::document(120);
    let ids = changed.object_ids().to_vec();
    for limit in [0, 4096, good.len() / 2] {
        let e = hd::testing::with_write_limit(limit, || {
            [
                changed.save_3dm(&file).unwrap_err(),
                changed.save_3dm_copy(&file).unwrap_err(),
                changed.export_3dm(&ids, &file).unwrap_err(),
            ]
        });
        for e in e {
            assert!(
                e.message().contains("could not be written completely"),
                "{e:?}"
            );
        }
        assert!(std::fs::read(&file).unwrap() == good, "{limit}");
        assert_eq!(names(), ["good.3dm"], "{limit}");
    }
    // Where there was no file there is none, and the document has no file of its own.
    let other = f.0.join("other.3dm");
    hd::testing::with_write_limit(4096, || changed.save_3dm(&other).unwrap_err());
    assert_eq!(names(), ["good.3dm"]);
    assert_eq!(changed.path(), None);
    // The step that puts the file in its place fails: here is a folder.
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("kept"), b"kept").unwrap();
    let e = changed.save_3dm(&other).unwrap_err();
    assert!(e.message().contains("could not be replaced"), "{e:?}");
    assert_eq!(names().len(), 2);
    assert_eq!(std::fs::read(other.join("kept")).unwrap(), b"kept");
    // With room again it replaces the file.
    changed.save_3dm(&file).unwrap();
    assert!(std::fs::read(&file).unwrap() != good);
    assert_eq!(names().len(), 2);
    let back = hd::Document::open_3dm(&file).unwrap();
    assert_eq!(back.object_ids(), &ids[..]);
}

/// A file that must not be written is not replaced by another one either.
#[test]
fn a_read_only_file_is_not_replaced() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Folder::new("read-only");
    let file = f.0.join("a.3dm");
    let mut doc = fixture::document(100);
    doc.save_3dm(&file).unwrap();
    let good = std::fs::read(&file).unwrap();
    let writable = std::fs::metadata(&file).unwrap().permissions();
    let mut p = writable.clone();
    p.set_readonly(true);
    std::fs::set_permissions(&file, p).unwrap();
    let e = fixture::document(120).save_3dm(&file).unwrap_err();
    assert!(e.message().contains("it is read-only"), "{e:?}");
    assert!(std::fs::read(&file).unwrap() == good);
    assert_eq!(std::fs::read_dir(&f.0).unwrap().count(), 1);
    std::fs::set_permissions(&file, writable).unwrap();
}
