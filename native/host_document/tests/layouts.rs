// SPDX-License-Identifier: GPL-3.0-or-later
//! Layout pages (#1779, #1780): read, changed as transactions, saved and read again.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::testing::{view_table, write_layout_fixture};
use narwhal_host_document::Document;

fn pages(d: &Document) -> Vec<(String, [f64; 2])> {
    let all = d.layouts().iter();
    all.map(|p| (p.name.clone(), p.size_mm)).collect()
}

/// A page made here is a page view of the file, showing its whole size, and comes back.
#[test]
fn a_new_page_survives_save_and_reopen() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("layout-new");
    let mut doc = Document::new().unwrap();
    assert_eq!(doc.next_layout_name(), "Page 1");
    let mut t = doc.begin("Layout");
    let id = t.add_layout(" Page 1 ", [297.0, 210.0]).unwrap();
    assert!(t.commit());
    assert_eq!(doc.next_layout_name(), "Page 2");
    let out = s.file("new.3dm");
    doc.save_3dm(&out).unwrap();
    assert_eq!(
        view_table(&out).unwrap(),
        ["page 0 'Page 1' 297 x 210 mm shown 297 x 210 printer ''"]
    );
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(pages(&again), [("Page 1".to_string(), [297.0, 210.0])]);
    assert_eq!(again.layouts()[0].id, id);
    assert!(again.viewport_views().is_empty(), "a page is no viewport");
    doc.undo().unwrap();
    assert!(doc.layouts().is_empty());
}

/// Pages come in page order, are kept beside the model viewports, and keep the settings the
/// document does not model through every change.
#[test]
fn the_pages_of_a_file_are_kept_and_changed() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("layout-file");
    let (src, out) = (s.file("pages.3dm"), s.file("out.3dm"));
    write_layout_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let (a, b) = (
        ("Sheet A".to_string(), [420.0, 297.0]),
        ("Sheet B".to_string(), [297.0, 210.0]),
    );
    assert_eq!(pages(&doc), [a.clone(), b.clone()]);
    assert_eq!((doc.layouts()[0].objects, doc.layouts()[1].objects), (1, 0));
    assert_eq!(doc.viewport_views().len(), 1);

    // The panes of the app replace the model viewports only.
    let top = doc.viewport_views()[0].clone();
    doc.set_viewport_views(vec![top.clone(), top]);
    doc.save_3dm(&out).unwrap();
    let kept = view_table(&out).unwrap();
    assert_eq!(
        kept.iter().filter(|l| *l == "model Top").count(),
        2,
        "{kept:?}"
    );
    let sheet_b = "page 1 'Sheet B' 297 x 210 mm shown 297 x 210 printer 'Plotter'";
    let sheet_a = "page 0 'Sheet A' 420 x 297 mm shown 420 x 297 printer 'Plotter'";
    assert!(
        kept.contains(&sheet_a.into()) && kept.contains(&sheet_b.into()),
        "{kept:?}"
    );

    let mut t = doc.begin("Layouts");
    t.rename_layout(1, "Plan").unwrap();
    t.copy_layout(1, "Plan 2").unwrap();
    t.move_layout(0, 2).unwrap();
    assert!(t.commit());
    doc.save_3dm(&out).unwrap();
    let changed: Vec<String> = view_table(&out).unwrap();
    assert_eq!(
        changed[2..],
        [
            "page 0 'Plan' 297 x 210 mm shown 297 x 210 printer 'Plotter'",
            "page 1 'Plan 2' 297 x 210 mm shown 297 x 210 printer 'Plotter'",
            "page 2 'Sheet A' 420 x 297 mm shown 420 x 297 printer 'Plotter'",
        ]
    );
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(
        again.layouts()[2].objects,
        1,
        "the line is still on its page"
    );
    assert_ne!(again.layouts()[0].id, again.layouts()[1].id);
    doc.undo().unwrap();
    assert_eq!(pages(&doc), [a, b]);
}

/// Another size is saved, and the page is shown whole; the page's other settings, what is on
/// it and the page beside it stay. Undo brings the old size back.
#[test]
fn a_page_of_a_file_gets_another_size() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("layout-size");
    let (src, out) = (s.file("pages.3dm"), s.file("out.3dm"));
    write_layout_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let before = doc.layouts().to_vec();
    let mut t = doc.begin("LayoutProperties");
    t.resize_layout(0, [210.0, 594.0]).unwrap();
    for wrong in [[0.0, 5.0], [5.0, -1.0], [f64::NAN, 5.0], [5.0, 100_001.0]] {
        let e = t.resize_layout(1, wrong).unwrap_err();
        assert!(e.message().contains("at most 100 m"), "{}", e.message());
    }
    assert!(t.resize_layout(2, [5.0, 5.0]).is_err());
    assert!(t.commit());
    doc.save_3dm(&out).unwrap();
    let views = view_table(&out).unwrap();
    for line in [
        "page 0 'Sheet A' 210 x 594 mm shown 210 x 594 printer 'Plotter'",
        "page 1 'Sheet B' 297 x 210 mm shown 297 x 210 printer 'Plotter'",
    ] {
        assert!(views.contains(&line.into()), "{line}: {views:?}");
    }
    let again = Document::open_3dm(&out).unwrap();
    assert_eq!(again.layouts()[0].objects, 1);
    assert_eq!(again.layouts()[0].id, before[0].id);
    doc.undo().unwrap();
    assert_eq!(doc.layouts(), before);
}

/// What is refused changes nothing.
#[test]
fn wrong_names_sizes_and_pages_with_objects_are_refused() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("layout-refused");
    let src = s.file("pages.3dm");
    write_layout_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let mut t = doc.begin("Layouts");
    for (r, why) in [
        (
            t.add_layout("sheet a", [100.0, 100.0]).map(|_| ()),
            "already",
        ),
        (
            t.add_layout("  ", [100.0, 100.0]).map(|_| ()),
            "needs a name",
        ),
        (t.add_layout("New", [0.0, 100.0]).map(|_| ()), "above 0"),
        (
            t.add_layout("New", [100.0, f64::NAN]).map(|_| ()),
            "above 0",
        ),
        (t.rename_layout(1, "SHEET A"), "already"),
        (
            t.copy_layout(0, "New").map(|_| ()),
            "copying a layout with objects",
        ),
        (t.delete_layout(0), "deleting a layout with objects"),
        (t.delete_layout(2), "no such layout"),
        (t.move_layout(0, 2), "no such layout"),
    ] {
        let e = r.unwrap_err();
        assert!(e.message().contains(why), "{why}: {}", e.message());
    }
    // Its own name in other letters is no clash.
    t.rename_layout(1, "SHEET B").unwrap();
    t.delete_layout(1).unwrap();
    assert!(t.commit());
    assert_eq!(doc.layouts().len(), 1);
}
