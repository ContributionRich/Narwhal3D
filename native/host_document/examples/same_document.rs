// SPDX-License-Identifier: GPL-3.0-or-later
//! `same_document A.3dm B.3dm`: exit 0 when two saved documents hold the same content,
//! else print the differences and exit 1. Used to qualify a Windows build's save against
//! the Linux build's (native/narwhal_host_bundle/WINDOWS.md).
//!
//! Compared: the canonical record stream (`testing::records`: settings and every table
//! record; chunk CRCs and userdata copy counters zeroed). Records present in both files
//! under the same id must be byte-identical. Records created in each run (a new object
//! gets a fresh random id) are matched per table as a multiset, with their own id bytes
//! masked. The preview image, timestamps and file properties are outside the records.
use narwhal_host_document::testing::{records, Records};
use std::collections::BTreeMap;
use std::path::Path;

fn masked(id: &[u8; 16], bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i + 16 <= out.len() {
        if out[i..i + 16] == id[..] {
            out[i..i + 16].fill(0);
            i += 16;
        } else {
            i += 1;
        }
    }
    out
}

/// Where two differing records first part, with a little context, for the report.
fn first_difference(a: &[u8], b: &[u8]) -> String {
    let at = a
        .iter()
        .zip(b)
        .position(|(x, y)| x != y)
        .unwrap_or(a.len().min(b.len()));
    let window = |r: &[u8]| r[at.saturating_sub(8).min(r.len())..(at + 24).min(r.len())].to_vec();
    format!(
        " (lengths {} vs {}; first at byte {at}: {:02x?} vs {:02x?})",
        a.len(),
        b.len(),
        window(a),
        window(b)
    )
}

/// A table's records found in only the first and only the second document.
type OnlyIn = (Vec<Vec<u8>>, Vec<Vec<u8>>);

/// The differences between two record sets (empty: same document).
fn differences(a: &Records, b: &Records) -> Vec<String> {
    let mut out = Vec::new();
    if a.settings != b.settings {
        out.push("settings differ".into());
    }
    let mut only: BTreeMap<u32, OnlyIn> = BTreeMap::new();
    for ((kind, id), bytes) in &a.tables {
        match b.tables.get(&(*kind, *id)) {
            Some(other) if other == bytes => {}
            Some(other) => out.push(format!(
                "table {kind}: record {:02x?} differs{}",
                id.0,
                first_difference(bytes, other)
            )),
            None => only.entry(*kind).or_default().0.push(masked(&id.0, bytes)),
        }
    }
    for ((kind, id), bytes) in &b.tables {
        if !a.tables.contains_key(&(*kind, *id)) {
            only.entry(*kind).or_default().1.push(masked(&id.0, bytes));
        }
    }
    for (kind, (mut x, mut y)) in only {
        x.sort();
        y.sort();
        if x != y {
            out.push(format!(
                "table {kind}: new records differ ({} vs {})",
                x.len(),
                y.len()
            ));
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [a, b] = args.as_slice() else {
        eprintln!("usage: same_document A.3dm B.3dm");
        std::process::exit(2);
    };
    let read = |p: &str| {
        records(Path::new(p)).unwrap_or_else(|e| {
            eprintln!("same_document: {p}: {e}");
            std::process::exit(2)
        })
    };
    let (ra, rb) = (read(a), read(b));
    let diffs = differences(&ra, &rb);
    let count: usize = ra.tables.len();
    if diffs.is_empty() {
        println!("same document: {count} records");
    } else {
        for d in &diffs {
            println!("{d}");
        }
        std::process::exit(1);
    }
}
