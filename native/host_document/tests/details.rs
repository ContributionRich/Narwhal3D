// SPDX-License-Identifier: GPL-3.0-or-later
//! Details (#1778): windows on a layout page, added, undone, saved and read again.
mod common;
use common::{require_opennurbs, Scratch};
use narwhal_host_document::details::Detail;
use narwhal_host_document::testing::write_layout_fixture;
use narwhal_host_document::{Document, Id, NamedView};

/// A view from above, `half` the width and height it shows.
fn top(half: [f64; 2], target: [f64; 3]) -> NamedView {
    let [x, y] = half;
    let eye = [target[0], target[1], target[2] + 50.0];
    let frustum = [-x, x, -y, y, 1.0, 1000.0];
    let (down, up) = ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0]);
    NamedView::new("Top", true, eye, down, up, frustum, target)
}

fn close(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9)
}

/// A document with a page and a detail of 100 x 50 mm at 1:2 on it.
fn with_detail(lock: bool) -> (Document, Id, Id) {
    let mut doc = Document::new().unwrap();
    let mut t = doc.begin("Layout");
    let page = t.add_layout("Page 1", [297.0, 210.0]).unwrap();
    assert!(t.commit());
    let d = Detail {
        rect_mm: [10.0, 20.0, 110.0, 70.0],
        scale: Some(0.5),
        view: top([100.0, 50.0], [3.0, 4.0, 5.0]),
    };
    assert_eq!(doc.detail_half_size(100.0, 50.0, 0.5), [100.0, 50.0]);
    let layer = doc.layers()[0].id;
    let mut t = doc.begin("Detail");
    let id = t.add_detail(page, &d, lock, layer).unwrap();
    assert!(t.commit());
    (doc, page, id)
}

fn check(doc: &Document, page: Id, id: Id) {
    let all = doc.details(page);
    assert_eq!(all.len(), 1);
    let (k, d) = &all[0];
    assert_eq!(*k, id);
    assert!(close(&d.rect_mm, &[10.0, 20.0, 110.0, 70.0]), "{d:?}");
    assert!(close(&[d.scale.unwrap()], &[0.5]), "{d:?}");
    assert!(d.view.parallel);
    assert!(close(&d.view.frustum[..4], &[-100.0, 100.0, -50.0, 50.0]));
    assert!(close(&d.view.target, &[3.0, 4.0, 5.0]));
    assert!(close(&d.view.direction, &[0.0, 0.0, -1.0]));
}

/// One Undo step; saved in both kinds of file with its place, scale and camera.
#[test]
fn a_detail_is_added_undone_saved_and_read() {
    if !require_opennurbs() {
        return;
    }
    let s = Scratch::new("detail-new");
    for lock in [true, false] {
        let (mut doc, page, id) = with_detail(lock);
        check(&doc, page, id);
        assert_eq!(doc.objects_on(page), [id]);
        let n = doc.undo_count();
        doc.undo().unwrap();
        assert!(doc.details(page).is_empty());
        doc.redo().unwrap();
        check(&doc, page, id);
        assert_eq!(doc.undo_count(), n);
        let (a, b) = (s.file("detail.3dm"), s.file("detail.narwhal"));
        doc.save_3dm(&a).unwrap();
        doc.save_narwhal(&b).unwrap();
        check(&Document::open_3dm(&a).unwrap(), page, id);
        check(&Document::open_narwhal(&b).unwrap(), page, id);
        // Saved once more from the file, and with a change to its attributes.
        let mut again = Document::open_3dm(&a).unwrap();
        let mut o = again.object(id).unwrap().clone();
        o.attributes.name = "Plan".into();
        let mut t = again.begin("Name");
        t.replace_object(o).unwrap();
        assert!(t.commit());
        again.save_3dm(&b.with_extension("3dm")).unwrap();
        check(
            &Document::open_3dm(&b.with_extension("3dm")).unwrap(),
            page,
            id,
        );
    }
}

/// Another unit changes the numbers, not what is seen nor the place on the page.
#[test]
fn a_detail_shows_the_same_after_a_change_of_units() {
    if !require_opennurbs() {
        return;
    }
    for lock in [true, false] {
        let (mut doc, page, _) = with_detail(lock);
        let mut t = doc.begin("Units");
        t.set_units(3, true).unwrap(); // centimetres
        assert!(t.commit());
        let (_, d) = doc.details(page).remove(0);
        assert!(close(&d.rect_mm, &[10.0, 20.0, 110.0, 70.0]), "{d:?}");
        assert!(close(&[d.scale.unwrap()], &[0.5]), "{d:?}");
        assert!(close(&d.view.frustum[..4], &[-10.0, 10.0, -5.0, 5.0]));
        assert!(close(&d.view.target, &[0.3, 0.4, 0.5]));
        assert!(close(&d.view.location, &[0.3, 0.4, 5.5]));
    }
}

/// A page goes with its details, in one step. Anything else on it keeps it.
#[test]
fn a_page_is_deleted_with_its_details() {
    if !require_opennurbs() {
        return;
    }
    let (mut doc, page, id) = with_detail(true);
    let mut t = doc.begin("Layouts");
    let e = t.copy_layout(0, "Page 2").unwrap_err();
    assert!(e.message().contains("copying a layout with objects"));
    t.delete_layout(0).unwrap();
    assert!(t.commit());
    assert!(doc.object(id).is_none());
    doc.undo().unwrap();
    check(&doc, page, id);

    let s = Scratch::new("detail-page");
    let src = s.file("pages.3dm");
    write_layout_fixture(&src).unwrap();
    let mut doc = Document::open_3dm(&src).unwrap();
    let (page, layer) = (doc.layouts()[0].id, doc.layers()[0].id);
    let line = doc.objects_on(page);
    let d = Detail {
        rect_mm: [0.0, 0.0, 20.0, 10.0],
        scale: None,
        view: top([10.0, 5.0], [0.0; 3]),
    };
    let mut t = doc.begin("Detail");
    t.add_detail(page, &d, false, layer).unwrap();
    assert!(t.commit());
    let mut t = doc.begin("Layouts");
    let e = t.delete_layout(0).unwrap_err();
    assert!(e.message().contains("has 1"), "{}", e.message());
    drop(t);
    assert_eq!(doc.objects_on(page).len(), 2);
    assert!(doc.page_of(doc.object(line[0]).unwrap()).is_some());
}

/// What is refused adds nothing.
#[test]
fn a_detail_without_an_area_or_a_page_is_refused() {
    if !require_opennurbs() {
        return;
    }
    let (mut doc, page, _) = with_detail(true);
    let layer = doc.layers()[0].id;
    let (_, good) = doc.details(page).remove(0);
    for (on, rect_mm, why) in [
        (page, [10.0, 20.0, 10.0, 70.0], "a width and a height"),
        (page, [10.0, 20.0, 110.0, 20.0], "a width and a height"),
        (page, [10.0, f64::NAN, 110.0, 20.0], "a width and a height"),
        (layer, good.rect_mm, "no such layout"),
    ] {
        let d = Detail {
            rect_mm,
            ..good.clone()
        };
        let mut t = doc.begin("Detail");
        let e = t.add_detail(on, &d, true, layer).unwrap_err();
        assert!(e.message().contains(why), "{}", e.message());
        assert!(!t.commit());
    }
    assert_eq!(doc.details(page).len(), 1);
}
