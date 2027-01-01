// SPDX-License-Identifier: GPL-3.0-or-later
//! Linetypes, dimension styles, hatch patterns and the file preview: read, edit as
//! transactions (one Undo record), save, reopen.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{records, write_linetype_fixture, write_structures_fixture};
use narwhal_host_document::testing::{
    dim_style_in_words, records, write_linetype_fixture, write_structures_fixture,
    write_styles_fixture,
};
    Document, Id, MAX_PREVIEW_SIDE, SOURCE_OBJECT, UNITS_INCHES, UNITS_MILLIMETERS,
};
use std::path::PathBuf;

fn tid(kind: u8, tag: u8) -> Id {
    let mut b = [0u8; 16];
    b[14] = kind;
    b[15] = tag;
    Id(b)
}
fn oid(tag: u8) -> Id {
    tid(0, tag)
}
fn fixture(s: &Scratch) -> PathBuf {
    let p = s.file("structures.3dm");
    write_structures_fixture(&p).unwrap();
    p
}

#[test]
fn reads_linetypes_dimension_styles_and_hatch_patterns() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("tab-read");
    let doc = Document::open_3dm(&fixture(&s)).unwrap();
    let dashed = tid(0xAB, 1);
    let lts: Vec<_> = doc
        .linetypes()
        .iter()
        .map(|l| (l.id, l.name.as_str(), l.segments.clone()))
        .collect();
    assert_eq!(lts, [(dashed, "Dashed", vec![(2.0, true), (1.0, false)])]);
    let layer = doc.layers()[0].id;
    assert_eq!(doc.layer_linetype(layer).map(|l| l.id), Some(dashed));
    assert_eq!(
        doc.object_linetype(oid(1), None).unwrap().map(|l| l.id),
        Some(dashed),
        "by layer"
    );
    let mech = doc.dim_styles().iter().find(|d| d.name == "Mech").unwrap();
    assert_eq!(
        (mech.id, mech.text_height, mech.arrow_size),
        (tid(0xAC, 1), 3.5, 2.5)
    );
    assert_eq!(doc.current_dim_style(), mech.id);
    let hatches: Vec<_> = doc
        .hatch_patterns()
        .iter()
        .map(|h| (h.id, h.name.as_str(), h.solid, h.line_count))
        .collect();
    assert_eq!(hatches, [(tid(0xAD, 1), "Grid", false, 2)]);
    // The pattern's line families: Grid is a continuous line at 0 degrees and a
    // dashed one at 90 degrees through (0.1, 0), each one unit from the next.
    let grid = &doc.hatch_patterns()[0];
    let lines: Vec<_> = grid
        .lines
        .iter()
        .map(|l| (l.angle, l.base, l.offset, l.dashes.clone()))
        .collect();
    assert_eq!(
        lines,
        [
            (0.0, [0.0, 0.0], [0.0, 1.0], vec![]),
            (
                std::f64::consts::FRAC_PI_2,
                [0.1, 0.0],
                [0.0, 1.0],
                vec![0.5, -0.25]
            )
        ]
    );
}

#[test]
fn linetypes_add_rename_and_assign() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("tab-lt");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let dashed = tid(0xAB, 1);
    let layer = doc.layers()[0].id;
    let mut tx = doc.begin("Linetypes");
    assert!(tx
        .add_linetype("Dashed", vec![(1.0, true), (1.0, false)])
        .unwrap_err()
        .message()
        .contains("two"));
    assert!(tx.add_linetype("Odd", vec![(1.0, true)]).is_err());
    assert!(tx
        .add_linetype("Gap first", vec![(1.0, false), (1.0, true)])
        .is_err());
    assert!(tx
        .add_linetype("Zero", vec![(0.0, true), (1.0, false)])
        .is_err());
    let dots = tx
        .add_linetype("Dots", vec![(0.2, true), (0.8, false)])
        .unwrap();
    tx.rename_linetype(dashed, "Hidden line").unwrap();
    tx.set_layer_linetype(layer, Some(dots)).unwrap();
    assert!(tx
        .set_layer_linetype(layer, Some(Id::new_random()))
        .is_err());
    let mut o = tx.document().object(oid(2)).unwrap().clone();
    o.attributes.linetype_source = SOURCE_OBJECT;
    o.attributes.linetype = dashed;
    tx.replace_object(o).unwrap();
    let mut bad = tx.document().object(oid(3)).unwrap().clone();
    bad.attributes.linetype = Id::new_random();
    assert!(tx
        .replace_object(bad)
        .unwrap_err()
        .message()
        .contains("linetype"));
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), 1);
    let out = s.file("lt.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    let lts: Vec<_> = again
        .linetypes()
        .iter()
        .map(|l| (l.id, l.name.as_str(), l.segments.clone()))
        .collect();
    assert_eq!(
        lts,
        [
            (dashed, "Hidden line", vec![(2.0, true), (1.0, false)]),
            (dots, "Dots", vec![(0.2, true), (0.8, false)])
        ]
    );
    assert_eq!(again.layer_linetype(layer).map(|l| l.id), Some(dots));
    assert_eq!(
        again.object_linetype(oid(2), None).unwrap().map(|l| l.id),
        Some(dashed),
        "by object"
    );
    assert_eq!(
        again.object_linetype(oid(1), None).unwrap().map(|l| l.id),
        Some(dots),
        "by layer"
    );
    // clearing a saved layer linetype saves too
    let mut reopened = Document::open_3dm(&out).unwrap();
    let mut tx = reopened.begin("Layer linetype");
    tx.set_layer_linetype(layer, None).unwrap();
    assert!(tx.commit());
    let cleared = s.file("cleared.3dm");
    reopened.save_3dm(&cleared).unwrap();
    assert!(Document::open_3dm(&cleared)
        .unwrap()
        .layer_linetype(layer)
        .is_none());
    doc.undo().unwrap();
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}

#[test]
fn dimension_style_current_and_sizes_in_one_undo() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("tab-ds");
    let src = fixture(&s);
    let mut doc = Document::open_3dm(&src).unwrap();
    let mech = tid(0xAC, 1);
    let other = doc
        .dim_styles()
        .iter()
        .find(|d| d.name == "Arch")
        .map(|d| d.id);
    assert!(other.is_some());
    let mut tx = doc.begin("Dimension style");
    assert!(
        tx.edit_dim_style(mech, 0.0, 1.0).is_err() && tx.edit_dim_style(mech, 1.0, -1.0).is_err()
    );
    assert!(tx.edit_dim_style(Id::new_random(), 1.0, 1.0).is_err());
    assert!(tx.set_current_dim_style(Id::new_random()).is_err());
    tx.edit_dim_style(mech, 5.0, 4.0).unwrap();
    if let Some(o) = other {
        tx.set_current_dim_style(o).unwrap();
    }
    assert!(tx.commit());
    assert_eq!(doc.undo_count(), 1);
    let out = s.file("ds.3dm");
    doc.save_3dm(&out).unwrap();
    let again = Document::open_3dm(&out).unwrap();
    let m = again.dim_styles().iter().find(|d| d.id == mech).unwrap();
    assert_eq!((m.text_height, m.arrow_size), (5.0, 4.0));
    if let Some(o) = other {
        assert_eq!(again.current_dim_style(), o);
    }
    doc.undo().unwrap();
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}

#[test]
fn preview_is_written_on_save_and_read_from_the_opened_file() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("tab-prev");
    let mut doc = Document::open_3dm(&fixture(&s)).unwrap();
    assert_eq!(doc.opened_preview().unwrap(), None, "the fixture has none");
    assert!(doc.set_preview(0, 4, vec![], false).is_err());
    assert!(
        doc.set_preview(2, 2, vec![0; 15], false).is_err(),
        "pixels must match the size"
    );
    assert!(doc
        .set_preview(
            MAX_PREVIEW_SIDE + 1,
            1,
            vec![0; (MAX_PREVIEW_SIDE as usize + 1) * 4],
            false
        )
        .is_err());
    let red: Vec<u8> = [200u8, 0, 0, 255].repeat(16 * 16);
    doc.set_preview(16, 16, red, false).unwrap();
    let out = s.file("preview.3dm");
    doc.save_3dm(&out).unwrap();
    assert_eq!(doc.preview_error(), None);
    let (w, h, px) = Document::open_3dm(&out)
        .unwrap()
        .opened_preview()
        .unwrap()
        .expect("a preview");
    assert!(w > 0 && h > 0 && px.len() == (w * h * 4) as usize);
    let mid = ((h / 2 * w + w / 2) * 4) as usize;
    assert!(
        px[mid] > 150 && px[mid + 1] < 50 && px[mid + 2] < 50,
        "the host's image: {:?}",
        &px[mid..mid + 4]
    );
}

/// A linetype's pattern units come from openNURBS: millimetres unless the linetype says
/// AlwaysModelDistances, so a 1 mm dash is 1/25.4 of an inch model's unit and a model
/// distance dash is one unit. An old-style file (the structures fixture, written without
/// the flag) reads as millimetres; the model space scale is read; both survive a save.
#[test]
fn linetype_pattern_units_and_model_scale_are_read() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("tab-ltunits");
    let old = Document::open_3dm(&fixture(&s)).unwrap();
    assert!(!old.linetypes()[0].model_distances);
    assert_eq!(
        old.linetypes()[0].pattern_units(UNITS_INCHES),
        UNITS_MILLIMETERS
    );
    assert_eq!(old.linetype_scale(), 1.0);
    for (model, want) in [(false, 1.0 / 25.4), (true, 1.0)] {
        let p = s.file(&format!("lt-{model}.3dm"));
        write_linetype_fixture(&p, UNITS_INCHES, model, 2.5).unwrap();
        let mut doc = Document::open_3dm(&p).unwrap();
        let lt = doc.linetypes()[0].clone();
        assert_eq!(lt.model_distances, model);
        assert_eq!(
            lt.pattern_units(UNITS_INCHES),
            if model {
                UNITS_INCHES
            } else {
                UNITS_MILLIMETERS
            }
        );
        let f = doc.linetype_to_model(&lt).unwrap();
        assert!((f - want).abs() < 1e-15, "{model}: {f}");
        assert_eq!(doc.linetype_scale(), 2.5);
        // A save keeps the file's flag and scale (a new linetype is millimetres).
        let mut tx = doc.begin("lt");
        tx.add_linetype("New", vec![(1.0, true), (1.0, false)])
            .unwrap();
        tx.commit();
        let out = s.file(&format!("lt-{model}-saved.3dm"));
        doc.save_3dm(&out).unwrap();
        let back = Document::open_3dm(&out).unwrap();
        let by = |n: &str| {
            back.linetypes()
                .iter()
                .find(|l| l.name == n)
                .unwrap()
                .model_distances
        };
        assert_eq!((by("Dash1"), by("New")), (model, false));
        assert_eq!(back.linetype_scale(), 2.5);
    }
}

/// ImportAnnotationStyles (#1785): every setting of a file's style arrives, also those the
/// document does not model, and reaches a saved file; lengths follow the units.
#[test]
fn imported_dimension_styles_keep_all_their_settings() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("tab-styles");
    let (mm, inch) = (s.file("mm.3dm"), s.file("inch.3dm"));
    write_styles_fixture(&mm, false).unwrap();
    write_styles_fixture(&inch, true).unwrap();
    let same = "height 8 arrow 4 offset 0.75 digits 5 suffix ' pcs' arrowhead 3 unit 2";
    assert_eq!(dim_style_in_words(&mm, "Mech").unwrap(), same);
    let mut doc = Document::new().unwrap();
    let file = Document::open_3dm(&mm).unwrap();
    let mut tx = doc.begin("Styles");
    let done = tx.import_dim_styles(&file, false).unwrap();
    assert!(tx.commit());
    assert_eq!(done.added, ["Mech", "Shop", "Default"]);
    assert_eq!(done.block_arrows, ["Blocks"]);
    let out = s.file("out.3dm");
    doc.save_3dm(&out).unwrap();
    assert_eq!(dim_style_in_words(&out, "Mech").unwrap(), same);
    let again = Document::open_3dm(&out).unwrap();
    let ids = |d: &Document| -> Vec<Id> { d.dim_styles().iter().map(|s| s.id).collect() };
    assert_eq!(ids(&again), ids(&doc));

    // From inches, over a style of this name; a later edit of its sizes is kept too.
    let file = Document::open_3dm(&inch).unwrap();
    let mut tx = doc.begin("Styles");
    let done = tx.import_dim_styles(&file, true).unwrap();
    assert!(tx.commit());
    assert_eq!(done.replaced, ["Mech", "Shop", "Default"]);
    assert_eq!(
        ids(&again),
        ids(&doc),
        "a replaced style stays the same one"
    );
    doc.save_3dm(&out).unwrap();
    assert_eq!(
        dim_style_in_words(&out, "Mech").unwrap(),
        "height 203.2 arrow 101.6 offset 19.05 digits 5 suffix ' pcs' arrowhead 3 unit 2"
    );
    let mech = doc.dim_styles()[0].id;
    let mut tx = doc.begin("Edit");
    tx.edit_dim_style(mech, 5.0, 3.0).unwrap();
    assert!(tx.commit());
    doc.save_3dm(&out).unwrap();
    assert_eq!(
        dim_style_in_words(&out, "Mech").unwrap(),
        "height 5 arrow 3 offset 19.05 digits 5 suffix ' pcs' arrowhead 3 unit 2"
    );
}

/// In an opened file: a taken name keeps or gives up its settings, ids of the two files that
/// happen to be equal do not mix styles up, and Undo saves the file it was.
#[test]
fn a_dimension_style_with_a_taken_name_is_kept_or_replaced() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("tab-taken");
    let (src, mm) = (fixture(&s), s.file("mm.3dm"));
    write_styles_fixture(&mm, false).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let before = doc.dim_styles().to_vec();
    let mech = before.iter().find(|d| d.name == "Mech").unwrap().clone();
    let arch = before.iter().find(|d| d.name == "Arch").unwrap().clone();
    let file = Document::open_3dm(&mm).unwrap();
    let mut tx = doc.begin("Styles");
    let done = tx.import_dim_styles(&file, false).unwrap();
    assert!(tx.commit());
    assert_eq!(done.kept, ["Mech"]);
    assert_eq!(doc.dim_styles()[..before.len()], before[..]);
    let shop = doc.dim_styles().iter().find(|d| d.name == "Shop").unwrap();
    assert_ne!(shop.id, arch.id, "Shop has Arch's id in its own file");

    let mut tx = doc.begin("Styles");
    let done = tx.import_dim_styles(&file, true).unwrap();
    assert!(tx.commit());
    assert_eq!(done.replaced, ["Mech"]);
    assert!(done.added.is_empty() && done.same.contains(&"Shop".to_string()));
    let out = s.file("out.3dm");
    doc.save_3dm(&out).unwrap();
    assert!(dim_style_in_words(&out, "Mech")
        .unwrap()
        .starts_with("height 8 arrow 4 offset 0.75 digits 5"));
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.current_dim_style(), mech.id);
    let kept = again.dim_styles().iter().find(|d| d.id == arch.id).unwrap();
    assert_eq!((kept.name.as_str(), kept.text_height), ("Arch", 2.0));

    // The file's own styles, imported from the file itself, change nothing.
    let mut own = Document::open_3dm(&src).unwrap();
    let itself = Document::open_3dm(&src).unwrap();
    let mut tx = own.begin("Styles");
    let done = tx.import_dim_styles(&itself, true).unwrap();
    assert!(!tx.commit(), "{done:?}");

    doc.undo().unwrap();
    doc.undo().unwrap();
    let undone = s.file("undone.3dm");
    doc.save_3dm(&undone).unwrap();
    assert_eq!(records(&undone).unwrap(), records(&src).unwrap());
}
