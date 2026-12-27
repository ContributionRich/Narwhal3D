// SPDX-License-Identifier: GPL-3.0-or-later
//! The display reader (cpp/doc3dm.cpp) has the same limits as host_document's reader: the
//! fuzz reproducers (#1267) are refused quickly.
#![cfg(has_opennurbs)]
use narwhal_host::document;
use std::path::Path;
use std::time::{Duration, Instant};

#[test]
fn damaged_files_are_refused_quickly() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../host_document/tests/data/fuzz");
    let mut files = 0;
    for file in std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()) {
        if file.extension().is_none_or(|e| e != "3dm") {
            continue;
        }
        files += 1;
        let start = Instant::now();
        let opened = document::open(&file).is_ok();
        let time = start.elapsed();
        assert!(time < Duration::from_secs(3), "{file:?} took {time:?}");
        // Embedded files are not used by the display reader, and the objects are complete.
        let expected = file.ends_with("embedded-file-count.3dm");
        assert_eq!(opened, expected, "{file:?}: opened");
    }
    assert!(files >= 8, "reproducers missing");
}
