// SPDX-License-Identifier: GPL-3.0-or-later
//! Purge of one table at a time (#67): only what nothing uses goes, as one Undo record,
//! and it stays gone (and the rest stays named right) after save and reopen.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{
    records, reference_resave, write_purge_fixture, write_structures_fixture, Records,
};
use narwhal_host_document::{Document, Id, PurgeTable};
use std::path::{Path, PathBuf};

fn tid(kind: u8, tag: u8) -> Id {
    let mut b = [0u8; 16];
    (b[14], b[15]) = (kind, tag);
    Id(b)
}
fn oid(tag: u8) -> Id {
    tid(0, tag)
}
fn fixture(s: &Scratch) -> PathBuf {
    let p = s.file("purge.3dm");
    write_purge_fixture(&p).unwrap();
    p
}
fn styles(d: &Document) -> Vec<&str> {
    d.dim_styles().iter().map(|s| s.name.as_str()).collect()
}
fn patterns(d: &Document) -> Vec<&str> {
    d.hatch_patterns().iter().map(|p| p.name.as_str()).collect()
}
fn groups(d: &Document) -> Vec<&str> {
    d.groups().iter().map(|g| g.name.as_str()).collect()
}
fn files(d: &Document) -> Vec<&str> {
    d.embedded_files().iter().map(|f| f.name.as_str()).collect()
}
fn pattern_of(d: &Document, tag: u8) -> Id {
    d.annotation_info(oid(tag)).unwrap().hatch.unwrap().pattern
}
fn purge(d: &mut Document, table: PurgeTable) -> usize {
    let mut t = d.begin("Purge");
    let n = t.purge_table(table).unwrap();
    assert_eq!(t.commit(), n > 0, "an Undo record only when something went");
    n
}
/// The file's records without the embedded files: every save writes those anew.
fn compared(p: &Path) -> Records {
    const EMBEDDED_FILE: u32 = 15;
    let mut r = records(p).unwrap();
    r.tables.retain(|(table, _), _| *table != EMBEDDED_FILE);
    r
}
/// Save, undo, save again (equal to a save of the untouched file), and give back the reopened save.
fn saved(s: &Scratch, d: &mut Document, src: &Path) -> Document {
    let (out, undone) = (s.file("out.3dm"), s.file("undone.3dm"));
    d.save_3dm(&out).unwrap();
    assert_eq!(d.undo_count(), 1, "one Undo record");
    d.undo().unwrap();
    d.save_3dm(&undone).unwrap();
    let plain = s.file("plain.3dm");
    Document::open_3dm(src).unwrap().save_3dm(&plain).unwrap();
    assert!(
        compared(&undone) == compared(&plain),
        "Undo gives the file back"
    );
    Document::open_3dm(&out).unwrap()
}

#[test]
fn annotation_styles_in_use_or_current_stay() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("purge-style");
    let src = fixture(&s);
    let mut d = Document::open_3dm(&src).unwrap();
    let all = [
        "Unused",
        "Used",
        "InBlock",
        "Current",
        "Overridden",
        "Mark",
        "Unused too",
    ];
    assert_eq!(styles(&d), all);
    assert_eq!(purge(&mut d, PurgeTable::AnnotationStyles), 2);
    let kept = ["Used", "InBlock", "Current", "Overridden", "Mark"];
    assert_eq!(styles(&d), kept);
    assert_eq!(purge(&mut d, PurgeTable::AnnotationStyles), 0);
    let again = saved(&s, &mut d, &src);
    assert_eq!(styles(&d), all, "Undo");
    assert_eq!(styles(&again), kept);
    assert_eq!(again.current_dim_style(), tid(0xAC, 4));
    for (object, style) in [(2, 2), (3, 5), (0x11, 3)] {
        let info = again.annotation_info(oid(object)).unwrap();
        assert_eq!(info.dim_style, tid(0xAC, style));
        let own = if object == 3 { 9.0 } else { f64::from(style) };
        assert_eq!(info.text_height, own);
    }
}

/// Nothing but the current style in use: it is the one that stays.
#[test]
fn an_unused_current_annotation_style_stays() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("purge-last-style");
    let src = s.file("structures.3dm");
    write_structures_fixture(&src).unwrap();
    let mut d = Document::open_3dm(&src).unwrap();
    let n = d.dim_styles().len();
    assert!(n >= 2);
    assert_eq!(purge(&mut d, PurgeTable::AnnotationStyles), n - 1);
    assert_eq!(styles(&d), ["Mech"], "the current one");
}

#[test]
fn hatch_patterns_in_use_stay_and_keep_their_hatches() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("purge-pattern");
    let src = fixture(&s);
    let mut d = Document::open_3dm(&src).unwrap();
    let all = d.hatch_patterns().to_vec();
    assert_eq!(all.len(), 7);
    assert_eq!(purge(&mut d, PurgeTable::HatchPatterns), 2);
    let kept = [
        "Used",
        "InBlock",
        "ObjectSection",
        "LayerSection",
        "Current",
    ];
    assert_eq!(patterns(&d), kept);
    // an edited object is written anew, an untouched one as it was read
    let mut t = d.begin("Rename");
    for object in [1, 5] {
        let mut o = t.document().object(oid(object)).unwrap().clone();
        o.attributes.name = "renamed".into();
        t.replace_object(o).unwrap();
    }
    assert!(t.commit());
    let edited = s.file("edited.3dm");
    d.save_3dm(&edited).unwrap();
    d.undo().unwrap();
    let again = saved(&s, &mut d, &src);
    assert_eq!(d.hatch_patterns(), all, "Undo");
    for file in [Document::open_3dm(&edited).unwrap(), again] {
        assert_eq!(patterns(&file), kept);
        assert_eq!(pattern_of(&file, 1), tid(0xAD, 2));
        assert_eq!(pattern_of(&file, 0x10), tid(0xAD, 3));
        // the section styles still name their patterns: nothing more is unused
        let mut file = file;
        assert_eq!(purge(&mut file, PurgeTable::HatchPatterns), 0);
    }
}

/// The app's own format carries the purged tables too, and a hatch edited after a save
/// still names its own pattern in the next one.
#[test]
fn purged_tables_survive_the_native_format_and_a_second_save() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("purge-native");
    let mut d = Document::open_3dm(&fixture(&s)).unwrap();
    let counts = |d: &Document| (styles(d).len(), patterns(d).len(), groups(d).len());
    purge(&mut d, PurgeTable::AnnotationStyles);
    purge(&mut d, PurgeTable::HatchPatterns);
    purge(&mut d, PurgeTable::Groups);
    assert_eq!(counts(&d), (5, 5, 2));
    let first = s.file("first.narwhal");
    d.save_narwhal(&first).unwrap();
    let mut t = d.begin("Rotate the pattern");
    let mut hatch = t.document().annotation_info(oid(1)).unwrap().hatch.unwrap();
    hatch.rotation = 0.5;
    t.set_hatch(oid(1), &hatch).unwrap();
    assert!(t.commit());
    let second = s.file("second.narwhal");
    d.save_narwhal(&second).unwrap();
    for (path, rotation) in [(first, 0.0), (second, 0.5)] {
        let again = Document::open_narwhal(&path).unwrap();
        assert_eq!(counts(&again), (5, 5, 2));
        let read = again.annotation_info(oid(1)).unwrap().hatch.unwrap();
        assert_eq!((read.pattern, read.rotation), (tid(0xAD, 2), rotation));
        assert_eq!(pattern_of(&again, 0x10), tid(0xAD, 3));
    }
}

/// openNURBS gives a file without any annotation style one of its own making, with a new id
/// at every read: a save keeps it, and a purged one does not come back.
#[test]
fn a_made_up_annotation_style_is_kept_or_purged_like_any_other() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("purge-made-up");
    let bare = s.file("bare.3dm");
    let mut new = Document::new().unwrap();
    let mut t = new.begin("Point");
    t.add_linetype("Any", vec![(1.0, true), (1.0, false)])
        .unwrap();
    t.commit();
    new.save_3dm(&bare).unwrap();
    let made_up = ["Millimeter Small"];
    let mut d = Document::open_3dm(&bare).unwrap();
    assert_eq!(styles(&d), made_up);
    let (plain, host) = (s.file("plain.3dm"), s.file("host.3dm"));
    d.save_3dm(&host).unwrap();
    reference_resave(&bare, &plain).unwrap();
    let size = |p: &Path| std::fs::metadata(p).unwrap().len();
    assert!(
        size(&host).abs_diff(size(&plain)) < 64,
        "the style is written"
    );
    let file = Document::open_3dm(&fixture(&s)).unwrap();
    let mut t = d.begin("Import");
    t.import_dim_styles(&file, false).unwrap();
    t.commit();
    assert_eq!(purge(&mut d, PurgeTable::AnnotationStyles), 7);
    assert_eq!(styles(&d), made_up, "one always stays");
    let used = d.dim_styles()[0].id;
    let mut t = d.begin("Import");
    t.import_dim_styles(&file, false).unwrap();
    let next = t.document().dim_styles()[1].id;
    t.set_current_dim_style(next).unwrap();
    t.commit();
    assert_ne!(used, next);
    assert_eq!(purge(&mut d, PurgeTable::AnnotationStyles), 7);
    assert_eq!(styles(&d), ["Unused"]);
    d.save_3dm(&host).unwrap();
    assert_eq!(styles(&Document::open_3dm(&host).unwrap()), ["Unused"]);
}

/// A hatch that goes frees its pattern; a new document has nothing to purge.
#[test]
fn a_deleted_hatch_frees_its_pattern() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("purge-freed");
    let mut d = Document::open_3dm(&fixture(&s)).unwrap();
    let mut t = d.begin("Delete");
    t.delete_object(oid(1)).unwrap();
    t.delete_object(oid(2)).unwrap();
    t.commit();
    assert_eq!(purge(&mut d, PurgeTable::HatchPatterns), 3);
    assert!(!patterns(&d).contains(&"Used"));
    assert_eq!(purge(&mut d, PurgeTable::AnnotationStyles), 3);
    assert!(!styles(&d).contains(&"Used"));
    assert!(styles(&d).contains(&"Mark"));
}

#[test]
fn groups_without_any_member_go() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("purge-group");
    let src = fixture(&s);
    let mut d = Document::open_3dm(&src).unwrap();
    assert_eq!(groups(&d), ["Empty", "Hidden", "InBlock", "Empty too"]);
    assert_eq!(purge(&mut d, PurgeTable::Groups), 2);
    let again = saved(&s, &mut d, &src);
    assert_eq!(groups(&d), ["Empty", "Hidden", "InBlock", "Empty too"]);
    assert_eq!(groups(&again), ["Hidden", "InBlock"]);
    assert_eq!(again.group_members(tid(0xBB, 2)), [oid(4)]);
    assert_eq!(again.group_members(tid(0xBB, 3)), [oid(0x10), oid(0x11)]);
}

/// Images a texture of any kind, render content or the background names stay, as do files
/// that are no images.
#[test]
fn embedded_images_nothing_names_go() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("purge-image");
    let src = fixture(&s);
    let mut d = Document::open_3dm(&src).unwrap();
    assert_eq!(files(&d).len(), 7);
    assert_eq!(purge(&mut d, PurgeTable::Bitmaps), 2);
    let again = saved(&s, &mut d, &src);
    assert_eq!(files(&d).len(), 7, "Undo");
    let mut left = files(&again);
    left.sort_unstable();
    assert_eq!(
        left,
        [
            "backdrop.png",
            "bump.jpg",
            "content & sky.png",
            "notes.txt",
            "used.png"
        ]
    );
    assert_eq!(
        &*again.embedded_file("used.png").unwrap().bytes,
        b"used.png"
    );
}

/// Each type leaves every other table alone.
#[test]
fn only_the_table_asked_for_changes() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("purge-only");
    let src = fixture(&s);
    for table in [
        PurgeTable::AnnotationStyles,
        PurgeTable::Bitmaps,
        PurgeTable::BlockDefinitions,
        PurgeTable::Groups,
        PurgeTable::HatchPatterns,
        PurgeTable::Layers,
        PurgeTable::Linetypes,
        PurgeTable::Materials,
    ] {
        let mut d = Document::open_3dm(&src).unwrap();
        // the block loses its instance, the material its object; a layer and a linetype
        let mut t = d.begin("Unused entries");
        t.delete_object(oid(6)).unwrap();
        t.delete_object(oid(5)).unwrap();
        let layer = narwhal_host_document::Layer {
            id: Id::new_random(),
            name: "Spare".into(),
            ..t.document().layers()[0].clone()
        };
        t.add_layer(layer).unwrap();
        t.add_linetype("Spare", vec![(1.0, true), (1.0, false)])
            .unwrap();
        t.commit();
        let sizes = |d: &Document| {
            [
                d.dim_styles().len(),
                d.embedded_files().len(),
                d.blocks().len(),
                d.groups().len(),
                d.hatch_patterns().len(),
                d.layers().len(),
                d.linetypes().len(),
                d.materials().len(),
            ]
        };
        let before = sizes(&d);
        let n = purge(&mut d, table);
        let mut want = before;
        want[match table {
            PurgeTable::AnnotationStyles => 0,
            PurgeTable::Bitmaps => 1,
            PurgeTable::BlockDefinitions => 2,
            PurgeTable::Groups => 3,
            PurgeTable::HatchPatterns => 4,
            PurgeTable::Layers => 5,
            PurgeTable::Linetypes => 6,
            PurgeTable::Materials => 7,
        }] -= n;
        assert!(n > 0, "{table:?}");
        assert_eq!(sizes(&d), want, "{table:?}");
    }
}
