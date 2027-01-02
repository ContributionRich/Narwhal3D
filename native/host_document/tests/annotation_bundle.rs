// SPDX-License-Identifier: GPL-3.0-or-later
//! Annotation and dimension style bundles (#669). The models are written by
//! cpp/annotation_bundle_fixture.inc and read back through openNURBS' own model reader; the
//! expected values are the literals of that fixture.
use narwhal_host_document::annotation_bundle::{
    extract, replace, uuid_text, validate, Bundle, Refusal, Status, Uuid,
};
use narwhal_host_document::testing;
use std::path::PathBuf;

/// The fixture's ids: 00000669-0000-0000-0000-00000000KKTT.
fn id(kind: u8, tag: u8) -> Uuid {
    let mut out = [0; 16];
    (out[0], out[1], out[14], out[15]) = (0x69, 0x06, kind, tag);
    out
}
const A: u8 = 1;
const B: u8 = 2;
const C: u8 = 3;
const POINT: u8 = 4;
fn object(tag: u8) -> Uuid {
    id(0xA0, tag)
}
fn style(tag: u8) -> Uuid {
    id(0xD0, tag)
}

fn file(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("nhd-bundle-{}-{name}.3dm", std::process::id()))
}
fn model(name: &str, which: i32) -> Vec<u8> {
    let path = file(name);
    testing::write_bundle_fixture(&path, which).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    bytes
}
fn words(name: &str, bytes: &[u8]) -> Vec<String> {
    let path = file(name);
    std::fs::write(&path, bytes).unwrap();
    let text = testing::bundle_in_words(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    text.lines().map(String::from).collect()
}
fn refused<T: std::fmt::Debug>(r: Result<T, Refusal>, status: Status, annotation: Option<Uuid>) {
    let r = r.unwrap_err();
    assert_eq!((r.status, r.annotation), (status, annotation), "{r}");
}

/// A bundle without its archives: openNURBS counts copies in them, so they differ in a byte.
type Outline = (Vec<(Uuid, bool)>, Vec<(Uuid, Uuid, bool)>);
fn outline(b: &Bundle) -> Outline {
    (
        b.styles.iter().map(|s| (s.id, s.system)).collect(),
        (b.annotations.iter())
            .map(|a| (a.id, a.style, a.overridden))
            .collect(),
    )
}

const A_SOURCE: &str =
    "object 1 on Default: 'alpha' style d0/1 height 7 overridden 1 k v note on A";
const A_REPLACED: &str =
    "object 1 on Target: 'alpha' style d0/1 height 7 overridden 1 k v note on A";
const B_LINE: &str = "object 2 on Default: 'beta' style d0/1 height 2 overridden 0 k - note -";
const POINT_LINE: &str = "object 4 on Target: geometry";
const D_LINE: &str = "style d0/1 'Standard D' height 2 suffix ' pcs' tag Standard D";
const E_LINE: &str = "style d0/2 'Standard E' height 3 suffix ' pcs' tag Standard E";

/// A 32-bit tag and 64-bit length chunk at `at`: (tag, start and end of its body).
fn chunk(b: &[u8], at: usize) -> (u32, usize, usize) {
    let tag = u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
    let n = u64::from_le_bytes(b[at + 4..at + 12].try_into().unwrap()) as usize;
    (tag, at + 12, at + 12 + if tag >> 31 == 1 { 0 } else { n })
}
const DIMSTYLE_TABLE: u32 = 0x1000_0020;
const DIMSTYLE_RECORD: u32 = 0x2000_8075;
const OBJECT_TABLE: u32 = 0x1000_0013;
const OBJECT_RECORD: u32 = 0x2000_8070;
/// Where a table and its records are in an archive.
fn records(b: &[u8], table: u32, record: u32) -> (usize, Vec<(usize, usize)>) {
    let mut at = 32;
    loop {
        let (tag, start, end) = chunk(b, at);
        if tag == table {
            let (mut k, mut out) = (start, Vec::new());
            while k < end {
                let (tag, _, next) = chunk(b, k);
                if tag == record {
                    out.push((k, next));
                }
                k = next;
            }
            return (at, out);
        }
        at = end;
    }
}
fn find(b: &[u8], what: &[u8]) -> Vec<usize> {
    (0..=b.len() - what.len())
        .filter(|i| b[*i..].starts_with(what))
        .collect()
}
/// `b` without the dimension style `tag`, as if the record had never been written.
fn without_style(mut b: Vec<u8>, tag: u8) -> Vec<u8> {
    let (table, list) = records(&b, DIMSTYLE_TABLE, DIMSTYLE_RECORD);
    let (from, to) = *list
        .iter()
        .find(|(from, to)| !find(&b[*from..*to], &style(tag)).is_empty())
        .unwrap();
    let length = u64::from_le_bytes(b[table + 4..table + 12].try_into().unwrap());
    b[table + 4..table + 12].copy_from_slice(&(length - (to - from) as u64).to_le_bytes());
    b.drain(from..to);
    b
}

#[test]
fn an_override_and_its_shared_style_survive_bundle_replacement_write_and_read() {
    let source = model("accept-source", 0);
    let read = words("accept-source-read", &source);
    for line in [A_SOURCE, B_LINE, D_LINE, E_LINE] {
        assert!(read.iter().any(|l| l == line), "{line}: {read:#?}");
    }
    let bundle = extract(&source, &[object(A), object(B)]).unwrap();
    // one style for both, ids as in the file, only A overridden
    let (styles, annotations) = outline(&bundle);
    assert_eq!(styles, [(style(1), false)]);
    assert_eq!(
        annotations,
        [(object(A), style(1), true), (object(B), style(1), false)]
    );
    validate(&bundle).unwrap();
    let bundle = Bundle::decode(&bundle.encode().unwrap()).unwrap();

    // into a model that has D, and into one that does not
    for (which, c) in [(1, "has D"), (2, "lacks D")] {
        let target = model("accept-target", which);
        let copy = target.clone();
        let before = words("accept-before", &target);
        assert!(before[0].starts_with("object 1 on Target: 'old'"), "{c}");
        assert!(before[0].ends_with("k - note of the model"), "{c}");
        let made = replace(&target, &bundle).unwrap();
        assert_eq!(target, copy, "{c}: the model passed in is not changed");
        let after = words("accept-after", &made);
        // A has the bundle's contents and the model's layer; C and the point are as before
        assert_eq!(after[..2], [A_REPLACED, B_LINE], "{c}");
        assert_eq!(after[2..4], before[2..4], "{c}");
        assert_eq!(after[3], POINT_LINE, "{c}");
        for line in [D_LINE, E_LINE] {
            let n = after.iter().filter(|l| *l == line).count();
            assert_eq!(n, 1, "{c}: {line}: {after:#?}");
        }
        // and the result gives the same bundle again
        let again = extract(&made, &[object(A), object(B)]).unwrap();
        assert_eq!(outline(&again), outline(&bundle), "{c}");
    }
}

#[test]
fn replacing_one_annotation_leaves_the_other_users_of_its_style_alone() {
    let bundle = extract(&model("one-source", 0), &[object(A)]).unwrap();
    let after = words(
        "one-after",
        &replace(&model("one-target", 1), &bundle).unwrap(),
    );
    assert_eq!(after[..2], [A_REPLACED, B_LINE]);
}

#[test]
fn a_dimension_in_another_style_is_carried_too() {
    let source = model("dim-source", 0);
    let target = model("dim-target", 2);
    let old = words("dim-before", &target);
    assert!(old[2].ends_with("measures 8"), "{old:#?}");
    let bundle = extract(&source, &[object(C), object(A)]).unwrap();
    let styles: Vec<_> = bundle.styles.iter().map(|s| s.id).collect();
    assert_eq!(styles, [style(2), style(1)], "in the order they are needed");
    let after = words("dim-after", &replace(&target, &bundle).unwrap());
    assert_eq!(
        after[2],
        "object 3 on Default: '' style d0/2 height 3 overridden 0 k - note - measures 10"
    );
}

#[test]
fn a_missing_style_is_refused_by_the_annotations_id() {
    let whole = model("missing", 0);
    let cut = without_style(whole.clone(), 1);
    // openNURBS itself says nothing: it reads the file and moves A to another style
    let read = words("missing-read", &cut);
    assert!(
        read[0].starts_with("object 1") && !read[0].contains("d0/1"),
        "{read:#?}"
    );
    refused(
        extract(&cut, &[object(A)]),
        Status::MissingStyle,
        Some(object(A)),
    );
    refused(
        extract(&cut, &[object(C), object(B)]),
        Status::MissingStyle,
        Some(object(B)),
    );
    extract(&cut, &[object(C)]).unwrap();

    // in a bundle
    let mut bundle = extract(&whole, &[object(C), object(A)]).unwrap();
    bundle.styles.retain(|s| s.id != style(1));
    refused(validate(&bundle), Status::MissingStyle, Some(object(A)));
    refused(bundle.encode(), Status::MissingStyle, Some(object(A)));
    refused(
        replace(&whole, &bundle),
        Status::MissingStyle,
        Some(object(A)),
    );

    // in the model: writing it would move B to another style without a word
    let only_c = extract(&whole, &[object(C)]).unwrap();
    refused(
        replace(&cut, &only_c),
        Status::MissingStyle,
        Some(object(A)),
    );
}

#[test]
fn an_annotation_that_names_no_style_is_refused() {
    let mut bare = model("bare", 0);
    // B's record: the object's class, then its attributes with its id
    let (_, list) = records(&bare, OBJECT_TABLE, OBJECT_RECORD);
    let (from, to) = *(list.iter())
        .find(|(a, b)| !find(&bare[*a..*b], &object(B)).is_empty())
        .unwrap();
    let i = from + find(&bare[from..to], &style(1))[0];
    bare[i..i + 16].fill(0);
    // the class chunk follows the record's head and its 12-byte type chunk
    let (_, start, end) = chunk(&bare, from + 24);
    let fixed = testing::fix_checksums(&bare[start - 12..end]).unwrap();
    bare[start - 12..end].copy_from_slice(&fixed);
    refused(
        extract(&bare, &[object(B)]),
        Status::MissingStyle,
        Some(object(B)),
    );
}

#[test]
fn a_damaged_override_is_refused_by_the_annotations_id() {
    let whole = model("override", 0);
    // one bit of the overridden height, 7, in the stored record
    let at = find(&whole, &7.0f64.to_le_bytes());
    assert!(!at.is_empty());
    for i in &at {
        let mut bad = whole.clone();
        bad[*i] ^= 1;
        refused(
            extract(&bad, &[object(B), object(A)]),
            Status::Corrupt,
            Some(object(A)),
        );
        extract(&bad, &[object(B)]).unwrap();
        // nor is a model with a damaged neighbour written again
        let b = extract(&whole, &[object(B)]).unwrap();
        refused(replace(&bad, &b), Status::Corrupt, Some(object(A)));
    }

    // the same in a bundle, where only openNURBS can tell
    let bundle = extract(&whole, &[object(B), object(A)]).unwrap();
    let mut bad = bundle.clone();
    let a = &mut bad.annotations[1].archive;
    let i = find(a, &7.0f64.to_le_bytes())[0];
    a[i] ^= 1;
    refused(validate(&bad), Status::Corrupt, Some(object(A)));
    refused(replace(&whole, &bad), Status::Corrupt, Some(object(A)));
}

#[test]
fn an_override_of_another_style_is_refused_and_not_dropped() {
    let whole = model("foreign", 0);
    let mut bundle = extract(&whole, &[object(A)]).unwrap();
    let archive = bundle.annotations[0].archive.clone();
    assert_eq!(testing::fix_checksums(&archive).unwrap(), archive);
    // D is named twice: by the annotation, then by the override
    let named = find(&archive, &style(1));
    assert_eq!(named.len(), 2);
    let mut bad = archive.clone();
    bad[named[1]..named[1] + 16].copy_from_slice(&style(7));
    // all checksums are right, so only the lost override can be noticed
    bundle.annotations[0].archive = testing::fix_checksums(&bad).unwrap();
    assert_ne!(bundle.annotations[0].archive, bad);
    refused(validate(&bundle), Status::Corrupt, Some(object(A)));
    refused(replace(&whole, &bundle), Status::Corrupt, Some(object(A)));
}

#[test]
fn a_damaged_style_is_refused_by_the_id_of_an_annotation_that_uses_it() {
    let whole = model("style", 0);
    let bundle = extract(&whole, &[object(C), object(B)]).unwrap();
    let (_, list) = records(&whole, DIMSTYLE_TABLE, DIMSTYLE_RECORD);
    let (from, to) = *list
        .iter()
        .find(|(a, b)| !find(&whole[*a..*b], &style(1)).is_empty())
        .unwrap();
    let height = find(&whole[from..to], &2.0f64.to_le_bytes())[0];
    let mut bad = whole.clone();
    bad[from + height] ^= 1;
    refused(
        extract(&bad, &[object(C), object(B)]),
        Status::Corrupt,
        Some(object(B)),
    );

    let mut carried = bundle.clone();
    let s = &mut carried.styles[1].archive;
    let i = find(s, &2.0f64.to_le_bytes())[0];
    s[i] ^= 1;
    refused(validate(&carried), Status::Corrupt, Some(object(B)));

    // another style's archive under D's id
    let mut swapped = bundle.clone();
    swapped.styles[1].archive = bundle.styles[0].archive.clone();
    refused(validate(&swapped), Status::Corrupt, Some(object(B)));
    // a model's style passed off as a built-in one
    let mut system = bundle.clone();
    system.styles[1].system = true;
    refused(validate(&system), Status::Corrupt, Some(object(B)));
    // an annotation said to have no override
    let mut flag = extract(&whole, &[object(A)]).unwrap();
    flag.annotations[0].overridden = false;
    refused(validate(&flag), Status::Corrupt, Some(object(A)));
}

#[test]
fn a_style_with_two_records_is_refused() {
    // E's record gets D's id, and right checksums for it
    let mut twice = model("twice-style", 0);
    let (_, list) = records(&twice, DIMSTYLE_TABLE, DIMSTYLE_RECORD);
    let (from, to) = *(list.iter())
        .find(|(a, b)| !find(&twice[*a..*b], &style(2)).is_empty())
        .unwrap();
    let i = from + find(&twice[from..to], &style(2))[0];
    twice[i..i + 16].copy_from_slice(&style(1));
    let (_, start, end) = chunk(&twice, from + 12);
    let fixed = testing::fix_checksums(&twice[start - 12..end]).unwrap();
    twice[start - 12..end].copy_from_slice(&fixed);
    refused(
        extract(&twice, &[object(A)]),
        Status::Invalid,
        Some(object(A)),
    );
    // and C's own style is gone with it
    refused(
        extract(&twice, &[object(C)]),
        Status::MissingStyle,
        Some(object(C)),
    );
}

#[test]
fn a_model_with_something_else_under_the_id_or_name_is_refused() {
    let bundle = extract(&model("clash-source", 0), &[object(B), object(A)]).unwrap();
    // D with another height; another style called "standard d"; A is a leader there
    for (which, who) in [(3, B), (4, B), (5, A)] {
        refused(
            replace(&model("clash-target", which), &bundle),
            Status::Conflict,
            Some(object(who)),
        );
    }
}

#[test]
fn objects_that_are_not_there_not_annotations_or_there_twice_are_refused() {
    let source = model("ids", 0);
    refused(
        extract(&source, &[object(A), object(50)]),
        Status::NotFound,
        Some(object(50)),
    );
    refused(
        extract(&source, &[object(POINT)]),
        Status::Unsupported,
        Some(object(POINT)),
    );
    refused(extract(&source, &[]), Status::Invalid, None);
    refused(
        extract(&source, &[object(A), object(A)]),
        Status::Invalid,
        None,
    );
    refused(extract(&source, &[[0; 16]]), Status::Invalid, None);

    let mut bundle = extract(&source, &[object(A)]).unwrap();
    bundle.annotations[0].id = object(50);
    refused(
        replace(&source, &bundle),
        Status::NotFound,
        Some(object(50)),
    );
    bundle.annotations[0].id = object(POINT);
    refused(
        replace(&source, &bundle),
        Status::Unsupported,
        Some(object(POINT)),
    );
    // C's id given to B
    let mut doubled = source.clone();
    for i in find(&source, &object(C)) {
        doubled[i..i + 16].copy_from_slice(&object(B));
    }
    refused(
        extract(&doubled, &[object(B)]),
        Status::Invalid,
        Some(object(B)),
    );
}

#[test]
fn an_annotation_in_a_built_in_style_keeps_it() {
    let source = model("system", 6);
    let bundle = extract(&source, &[object(A)]).unwrap();
    assert!(bundle.styles[0].system && bundle.annotations[0].overridden);
    validate(&bundle).unwrap();
    let mut listed = bundle.clone();
    listed.styles[0].system = false;
    refused(validate(&listed), Status::Corrupt, Some(object(A)));
    let made = replace(&model("system-target", 1), &bundle).unwrap();
    let after = words("system-after", &made);
    let tail = "height 7 overridden 1 k v note on A";
    assert!(after[0].starts_with("object 1 on Target: 'alpha'") && after[0].ends_with(tail));
    let again = extract(&made, &[object(A)]).unwrap();
    assert_eq!(outline(&again), outline(&bundle));
    assert_eq!(after[1], B_LINE);
}

#[test]
fn cut_off_or_foreign_archives_are_refused() {
    let whole = model("cut", 0);
    for n in [0, 31, 40, whole.len() / 2] {
        refused(extract(&whole[..n], &[object(A)]), Status::Corrupt, None);
    }
    let bundle = extract(&whole, &[object(A)]).unwrap();
    refused(
        replace(&whole[..whole.len() / 2], &bundle),
        Status::Corrupt,
        None,
    );
    let mut old = whole.clone();
    old[24..32].copy_from_slice(b"      50");
    refused(extract(&old, &[object(A)]), Status::Unsupported, None);
}

#[test]
fn every_damaged_byte_of_a_bundle_is_noticed() {
    let source = model("bytes", 0);
    let good = (extract(&source, &[object(A), object(B)]).unwrap())
        .encode()
        .unwrap();
    for i in 0..good.len() {
        let mut bad = good.clone();
        bad[i] ^= 0x10;
        assert!(Bundle::decode(&bad).is_err(), "byte {i}");
    }
    for n in [0, 7, 63, 64, good.len() - 1] {
        assert!(Bundle::decode(&good[..n]).is_err(), "{n} bytes");
    }
    let mut longer = good.clone();
    longer.push(0);
    refused(Bundle::decode(&longer), Status::Corrupt, None);
}

#[test]
fn record_rules_hold_without_opennurbs() {
    let good = extract(&model("rules", 0), &[object(A), object(C)]).unwrap();
    let broken = |f: &dyn Fn(&mut Bundle)| {
        let mut b = good.clone();
        f(&mut b);
        b.check_records().unwrap_err().status
    };
    assert_eq!(broken(&|b| b.annotations.clear()), Status::Invalid);
    assert_eq!(
        broken(&|b| b.annotations[1].id = b.annotations[0].id),
        Status::Invalid
    );
    assert_eq!(
        broken(&|b| b.styles[1].id = b.styles[0].id),
        Status::Invalid
    );
    assert_eq!(broken(&|b| drop(b.annotations.pop())), Status::Invalid);
    assert_eq!(broken(&|b| b.styles[0].archive.clear()), Status::Corrupt);
    assert_eq!(
        broken(&|b| b.styles[0].archive = vec![0; (64 << 20) + 1]),
        Status::Limit
    );
    assert_eq!(
        uuid_text(&object(A)),
        "00000669-0000-0000-0000-00000000a001"
    );
}

/// A model and a bundle with any one byte damaged: refused, or what comes out is right.
#[test]
fn one_damaged_byte_never_gives_a_wrong_annotation() {
    let source = model("fuzz", 0);
    let good = extract(&source, &[object(A)]).unwrap();
    let target = model("fuzz-target", 1);
    let (mut refusals, mut right) = (0, 0);
    let mut look = |bundle: Result<Bundle, Refusal>, at: String| match bundle
        .and_then(|b| replace(&target, &b))
    {
        Err(_) => refusals += 1,
        Ok(made) => {
            let after = words("fuzz-after", &made);
            assert_eq!(after[..2], [A_REPLACED, B_LINE], "{at}");
            right += 1;
        }
    };
    // every byte of the annotation as the bundle holds it
    for i in 0..good.annotations[0].archive.len() {
        let mut bad = good.clone();
        bad.annotations[0].archive[i] ^= 0x15;
        look(Ok(bad), format!("bundle byte {i}"));
    }
    // the styles, whose record the bundle carries too
    for i in 0..good.styles[0].archive.len() {
        let mut bad = good.clone();
        bad.styles[0].archive[i] ^= 0x15;
        let target = model("fuzz-without", 2);
        if let Ok(made) = replace(&target, &bad) {
            let after = words("fuzz-after", &made);
            assert!(
                after.iter().any(|l| l == D_LINE),
                "style byte {i}: {after:#?}"
            );
        }
    }
    // and a sample of the whole file
    for i in (0..source.len()).step_by(29) {
        let mut bad = source.clone();
        bad[i] ^= 0x15;
        look(extract(&bad, &[object(A)]), format!("file byte {i}"));
    }
    assert!(refusals > 1000 && right > 100, "{refusals} {right}");
}
