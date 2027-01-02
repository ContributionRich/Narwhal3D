// SPDX-License-Identifier: GPL-3.0-or-later
//! What `rescue_3dm` (Rescue3dmFile, #2019) leaves out, and that damage inside one object
//! never costs another.
mod common;
use common::*;
use narwhal_host_document::rescue::rescue_3dm;
use narwhal_host_document::testing::{write_audit_fixture, write_fixture};
use narwhal_host_document::Document;

const OBJECT_RECORD: [u8; 4] = 0x2000_8070u32.to_le_bytes();

/// Where each object record starts, and where the last one ends.
fn records(b: &[u8]) -> Vec<usize> {
    let mut at = b.windows(4).position(|w| w == OBJECT_RECORD).unwrap();
    let mut out = vec![at];
    while b[at..at + 4] == OBJECT_RECORD {
        at += 12 + u64::from_le_bytes(b[at + 4..at + 12].try_into().unwrap()) as usize;
        out.push(at);
    }
    out
}

/// The objects of the archive `bytes`: every byte of their geometry.
fn geometry(s: &Scratch, bytes: &[u8]) -> Vec<Vec<u8>> {
    let f = s.file("geometry.3dm");
    std::fs::write(&f, bytes).unwrap();
    let doc = Document::open_3dm(&f).unwrap();
    let ids = doc.object_ids().iter();
    ids.map(|id| doc.geometry_archive(*id).unwrap().to_vec())
        .collect()
}

#[test]
fn an_object_that_is_not_valid_is_left_out_and_counted() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("rescue-invalid");
    let f = s.file("audit.3dm");
    write_audit_fixture(&f).unwrap();
    let bytes = std::fs::read(&f).unwrap();
    let all = records(&bytes).len() - 1;
    let r = rescue_3dm(&bytes).unwrap();
    assert!(r.skipped.contains(&("not valid", 1)), "{:?}", r.skipped);
    let skipped: usize = r.skipped.iter().map(|(_, n)| n).sum();
    assert_eq!(r.objects + skipped, all);
    assert_eq!(records(&r.archive).len() - 1, r.objects);
}

/// One byte of an object damaged, at places all through its record: the objects before and
/// after it always arrive, byte for byte.
#[test]
fn damage_anywhere_in_one_object_costs_no_other() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("rescue-any");
    let f = s.file("good.3dm");
    write_fixture(&f).unwrap();
    let good = std::fs::read(&f).unwrap();
    let whole = rescue_3dm(&good).unwrap();
    assert!(whole.skipped.is_empty(), "{:?}", whole.skipped);
    let kept = geometry(&s, &whole.archive);
    let at = records(&good);
    assert!(kept.len() == whole.objects && kept.len() >= 3);
    let mut reasons = std::collections::BTreeSet::new();
    let (from, to) = (at[1], at[2]);
    let step = ((to - from) / 400).max(1);
    // the first bytes hold the marks and lengths: each of them
    for byte in (from..from + 60).chain((from + 60..to).step_by(step)) {
        let mut b = good.clone();
        b[byte] ^= 0x15;
        let r = rescue_3dm(&b).unwrap();
        reasons.extend(r.skipped.iter().map(|(w, _)| *w));
        let now = geometry(&s, &r.archive);
        let rest = now.len() - (kept.len() - 2);
        assert!(now[0] == kept[0], "byte {}: {:?}", byte - from, r.skipped);
        assert!(now[rest..] == kept[2..], "byte {}", byte - from);
        assert!(rest == 1 && !r.skipped.is_empty() || rest == 2);
    }
    for why in ["damaged record", "wrong checksum", "cannot be read"] {
        assert!(reasons.contains(why), "{reasons:?}");
    }
}

/// openNURBS reads nothing without the record of the version that wrote the file. A file of
/// the version written here gets a new one; an older one is refused by name.
#[test]
fn a_file_without_its_writers_version_is_read_only_when_it_is_of_this_version() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("rescue-writer");
    let f = s.file("good.3dm");
    write_fixture(&f).unwrap();
    let good = std::fs::read(&f).unwrap();
    let whole = rescue_3dm(&good).unwrap();
    let mark = 0xA000_0026u32.to_le_bytes();
    let at = good.windows(4).position(|w| w == mark).unwrap();
    let mut b = good.clone();
    b[at] ^= 1;
    let r = rescue_3dm(&b).unwrap();
    assert!(geometry(&s, &r.archive) == geometry(&s, &whole.archive));
    let version = b[..32].windows(2).position(|w| w == b"80").unwrap();
    b[version] = b'7';
    let why = rescue_3dm(&b).unwrap_err();
    assert!(why.message().contains("version that wrote it"), "{why:?}");
}
