// SPDX-License-Identifier: GPL-3.0-or-later
//! Annotation bundles (#669) reached through the app's library, on files the app's own
//! document writer saved.
use narwhal_host::annotation_bundle::{extract, replace, validate, Status};
use narwhal_host_document::{testing, Document};
use std::path::{Path, PathBuf};

fn file(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("nh-bundle-{}-{name}.3dm", std::process::id()))
}
/// The bytes of a fixture after the app opened it and saved it again.
fn saved_by_the_app(name: &str, which: i32) -> Vec<u8> {
    let (fixture, saved) = (
        file(&format!("{name}-fixture")),
        file(&format!("{name}-saved")),
    );
    testing::write_bundle_fixture(&fixture, which).unwrap();
    let mut doc = Document::open_3dm(&fixture).unwrap();
    doc.save_3dm(&saved).unwrap();
    take(&fixture);
    take(&saved)
}
fn take(path: &Path) -> Vec<u8> {
    let bytes = std::fs::read(path).unwrap();
    std::fs::remove_file(path).unwrap();
    bytes
}

#[test]
fn files_the_app_saved_exchange_annotations_exactly() {
    let (source, target) = (saved_by_the_app("source", 0), saved_by_the_app("target", 2));
    let mut a = [0; 16];
    (a[0], a[1], a[14], a[15]) = (0x69, 0x06, 0xA0, 1);
    let bundle = extract(&source, &[a]).unwrap();
    validate(&bundle).unwrap();
    let made = file("made");
    std::fs::write(&made, replace(&target, &bundle).unwrap()).unwrap();
    // openNURBS' own reader, and then the app's
    let words = testing::bundle_in_words(&made).unwrap();
    for line in [
        "object 1 on Target: 'alpha' style d0/1 height 7 overridden 1 k v note on A",
        "style d0/1 'Standard D' height 2 suffix ' pcs' tag Standard D",
    ] {
        assert_eq!(words.lines().filter(|l| *l == line).count(), 1, "{words}");
    }
    assert_eq!(Document::open_3dm(&made).unwrap().objects().count(), 4);
    take(&made);

    a[15] = 50;
    let refusal = extract(&source, &[a]).unwrap_err();
    assert_eq!(
        (refusal.status, refusal.annotation),
        (Status::NotFound, Some(a))
    );
    assert_eq!(
        narwhal_host::annotation_bundle_abi::narwhal_annotation_bundle_abi(),
        1
    );
}
