// SPDX-License-Identifier: GPL-3.0-or-later
//! Reproducers found by `examples/fuzz_3dm.rs` (#1267). Each must open or be refused quickly.
mod common;
use common::require_opennurbs;
use narwhal_host_document::Document;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn reproducer(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/fuzz")
        .join(name)
}

/// A chunk length claiming far more bytes than the file holds made openNURBS seek forward
/// in 2 GiB steps over a 63-bit distance: 15-20 s of CPU on a 34 KB file, against 0.03 s
/// for the intact file. The read must refuse it at once.
#[test]
fn chunk_length_past_the_end_of_the_file_is_refused_not_walked() {
    if !require_opennurbs() {
        return;
    }
    for name in [
        "seek-past-end-chunk-length-1.3dm",
        "seek-past-end-chunk-length-2.3dm",
    ] {
        let start = Instant::now();
        let _ = Document::open_3dm(&reproducer(name));
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "{name} took {:?}",
            start.elapsed()
        );
    }
}
