// SPDX-License-Identifier: GPL-3.0-or-later
//! Detail (#1778) and pages in a viewport, as typed and with the mouse.
use super::*;
use crate::app::tests::{app, four_views, last, typed};
use crate::buttons::Button;
use crate::render::Gpu;
use narwhal_ui_core::theme::ThemeId;

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

fn said(a: &App) -> String {
    a.hud.cmd.transcript().join("\n")
}

fn details(a: &App) -> Vec<Detail> {
    let page = doc(a).layouts()[0].id;
    doc(a).details(page).into_iter().map(|d| d.1).collect()
}

/// A model of one line from `a` to `b`, and an A4 page shown in the active viewport.
fn on_a_page(a: &mut App, line: &str) {
    typed(a, &format!("Line\n{line}\n"));
    typed(a, "Layout Plan\n");
    typed(a, "Layouts Show Plan\n");
    assert!(said(a).contains("\"Plan\" is shown"), "{}", last(a));
}

fn near(a: &[f64], b: &[f64], eps: f64) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() <= eps)
}

/// The pixel of a point of the page in the active viewport.
fn pixel(a: &App, p: [f64; 2]) -> (f64, f64) {
    let v = &a.scene.views[a.scene.active];
    v.page().unwrap().pixel(&v.camera, p)
}

/// Two corners and a scale: the top view at that scale, one Undo step, in the saved file.
#[test]
fn a_detail_shows_the_model_from_the_top_at_the_scale() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    on_a_page(&mut a, "0,0,0\n100,40,0");
    let steps = doc(&a).undo_count();
    // The corners in any order.
    typed(&mut a, "Detail 120,100 20,40 Scale=1:2\n");
    assert!(last(&a).contains("100 x 60 mm on \"Plan\", from the top at scale 0.5"));
    assert_eq!(doc(&a).undo_count(), steps + 1);
    let check = |d: &Detail| {
        assert!(near(&d.rect_mm, &[20.0, 40.0, 120.0, 100.0], 1e-9));
        assert!(near(&[d.scale.unwrap()], &[0.5], 1e-12), "{:?}", d.scale);
        assert!(d.view.parallel);
        assert!(near(&d.view.direction, &[0.0, 0.0, -1.0], 1e-12));
        assert!(near(&d.view.up, &[0.0, 1.0, 0.0], 1e-12));
        // 100 x 60 mm of paper at 1:2 are 200 x 120 mm of model, around its middle.
        assert!(near(
            &d.view.frustum[..4],
            &[-100.0, 100.0, -60.0, 60.0],
            1e-9
        ));
        assert!(near(&d.view.location[..2], &[50.0, 20.0], 1e-9));
    };
    let [d] = &details(&a)[..] else {
        panic!("one detail")
    };
    check(d);
    let id = doc(&a).details(doc(&a).layouts()[0].id)[0].0;
    let Ok(hd::display::DisplayGeometry::Detail(stored)) = doc(&a).display(id) else {
        panic!("a detail")
    };
    assert!(near(&[stored.page_per_model], &[0.5], 1e-12), "it is kept");
    let file = std::env::temp_dir().join(format!("nw-detail-{}.3dm", std::process::id()));
    a.history
        .authority
        .as_mut()
        .unwrap()
        .doc
        .save_3dm_copy(&file)
        .unwrap();
    let again = hd::Document::open_3dm(&file).unwrap();
    std::fs::remove_file(&file).ok();
    check(&again.details(again.layouts()[0].id)[0].1);
    typed(&mut a, "Undo\n");
    assert!(details(&a).is_empty());
    let shown = |a: &App| a.scene.views[a.scene.active].page().unwrap().details.len();
    assert_eq!(shown(&a), 0, "the viewport follows Undo");
    typed(&mut a, "Redo\n");
    assert_eq!((details(&a).len(), shown(&a)), (1, 1));
}

/// Without Scale the whole model is in the detail; a perspective one has no scale.
#[test]
fn a_detail_fits_the_model() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    on_a_page(&mut a, "0,0,0\n200,10,30");
    typed(&mut a, "Detail 20,20 120,80\n");
    typed(&mut a, "Detail Projection=Perspective 150,20 250,80\n");
    let all = details(&a);
    let [top, all_around] = &all[..] else {
        panic!("two details: {}", last(&a))
    };
    // 200 units in 100 mm with a margin of a tenth.
    assert!(
        near(&[top.scale.unwrap()], &[0.45], 1e-9),
        "{:?}",
        top.scale
    );
    assert_eq!((all_around.view.parallel, all_around.scale), (false, None));
    let v = &all_around.view;
    let (camera, _) =
        crate::page_view::tests_camera(v, [0.0, 0.0, 500.0, 300.0]).expect("a camera");
    let mut ends = Vec::new();
    for p in [[0.0; 3], [200.0, 10.0, 30.0]] {
        let (x, y) = crate::snap::project(&camera, p).expect("before the eye");
        assert!(camera.contains(x, y), "{p:?} at {x}, {y}");
        ends.push(x);
    }
    assert!(
        (ends[0] - ends[1]).abs() > 200.0,
        "it fills the detail: {ends:?}"
    );
}

/// A model viewport has no page to put a detail on.
#[test]
fn a_model_viewport_refuses_a_detail() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    typed(&mut a, "Layout Plan\n");
    let steps = doc(&a).undo_count();
    typed(&mut a, "Detail 20,20 120,80\n");
    assert!(last(&a).contains("the active viewport shows the model"));
    assert!(last(&a).contains("Layouts Show"), "{}", last(&a));
    assert!(a.doc_prompt.is_none());
    assert_eq!((details(&a).len(), doc(&a).undo_count()), (0, steps));
}

/// What is wrong is said and asked again; Esc and Enter end the command without a change.
#[test]
fn wrong_answers_change_nothing() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    on_a_page(&mut a, "0,0,0\n10,10,0");
    let steps = doc(&a).undo_count();
    typed(&mut a, "Detail\n");
    assert!(last(&a).contains(
        "First corner of the detail on \"Plan\", in mm: ( Projection=Parallel  Scale=Fit )"
    ));
    for (answer, says) in [
        ("Scale=0", "Scale is a number above 0"),
        ("Scale=1:0", "Scale is a number above 0"),
        (
            "Projection=Fisheye",
            "Projection is Parallel or Perspective",
        ),
        ("12", "\"12\" is not a corner"),
        ("1,2,3", "\"1,2,3\" is not a corner"),
        ("1,1 2,2 3,3", "a detail has two corners"),
        ("30,20 30,90", "need a width and a height"),
    ] {
        let before = a.hud.cmd.transcript().len();
        typed(&mut a, &format!("{answer}\n"));
        let new = a.hud.cmd.transcript()[before..].join("\n");
        assert!(new.contains(says), "{answer}: {new}");
        assert!(a.doc_prompt.is_some(), "{answer}");
    }
    typed(&mut a, "Scale\n");
    assert!(last(&a).contains("Scale, page length : model length, or Fit <Fit>:"));
    typed(&mut a, "1:20\n");
    assert!(last(&a).contains("Opposite corner, in mm: ( Projection=Parallel  Scale=0.05 )"));
    typed(&mut a, "Projection\n");
    assert!(said(&a).contains("a perspective detail has no Scale"));
    typed(&mut a, "Scale=Fit Projection\n");
    assert!(
        last(&a).contains("( Projection=Perspective )"),
        "{}",
        last(&a)
    );
    typed(&mut a, "Scale=2\n");
    assert!(said(&a).contains("Scale is only for Projection=Parallel"));
    a.doc_prompt_cancel();
    assert!(last(&a).contains("Detail cancelled"));
    typed(&mut a, "Detail 20,20\n");
    typed(&mut a, "\n");
    assert!(last(&a).contains("Detail cancelled"), "{}", last(&a));
    assert_eq!((details(&a).len(), doc(&a).undo_count()), (0, steps));
}

/// Corners are picked on the page, one beside it goes to its edge, and the page takes the
/// mouse: a press picks nothing of the model behind it, a drag and the wheel move the page.
#[test]
fn the_mouse_picks_corners_and_moves_the_page() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    on_a_page(&mut a, "-10,0,0\n10,0,0");
    let model = *a.scene.camera();
    let on_line = crate::snap::project(&model, [0.0; 3]).unwrap();
    a.click(on_line.0, on_line.1);
    assert!(a.scene.selected.is_empty(), "the line is not on the page");

    typed(&mut a, "Detail\n");
    let (x, y) = pixel(&a, [30.0, 30.0]);
    a.click(x, y);
    let (x, y) = pixel(&a, [100.0, 214.0]);
    a.cursor(x, y);
    assert_eq!(a.hud.marks.preview.len(), 4, "the rectangle follows");
    a.click(x, y);
    let all = details(&a);
    assert_eq!(all.len(), 1, "{}", last(&a));
    assert!(near(&all[0].rect_mm, &[30.0, 30.0, 100.0, 210.0], 1e-6));

    let before = pixel(&a, [50.0, 50.0]);
    a.nav_drag(Button::Right, 30.0, -20.0, 0);
    let moved = pixel(&a, [50.0, 50.0]);
    assert!(near(
        &[moved.0, moved.1],
        &[before.0 + 30.0, before.1 - 20.0],
        1e-6
    ));
    a.wheel(moved.0, moved.1, 1.0, 0);
    let still = pixel(&a, [50.0, 50.0]);
    assert!(
        near(&[still.0, still.1], &[moved.0, moved.1], 1e-6),
        "{still:?}"
    );
    let far = |a: &App| pixel(a, [150.0, 50.0]).0 - pixel(a, [50.0, 50.0]).0;
    let wide = far(&a);
    a.wheel(moved.0, moved.1, -1.0, 0);
    assert!(near(&[wide / far(&a)], &[1.2], 1e-9));
    assert_eq!(*a.scene.camera(), model, "the model view stays");
}

/// Another viewport keeps showing the model; its corner is refused while Detail runs.
#[test]
fn a_page_is_in_one_viewport() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = four_views();
    let top = a.scene.views.iter().position(|v| v.name == "Top").unwrap();
    let front = a
        .scene
        .views
        .iter()
        .position(|v| v.name == "Front")
        .unwrap();
    a.scene.active = top;
    typed(&mut a, "Point\n1,2,3\n");
    assert_eq!(a.hud.marks.points.len(), 4);
    on_a_page(&mut a, "-5,0,0\n5,0,0");
    assert_eq!(a.hud.marks.points.len(), 3, "none on the page");
    // The model behind the page is neither picked, snapped to nor highlighted.
    let c = a.scene.views[top].camera;
    let (x, y) = crate::snap::project(&c, [0.0; 3]).unwrap();
    assert!(a.scene.pick(x, y).is_none());
    a.press_with(x, y, false, false);
    a.cursor(x + 60.0, y + 60.0);
    assert!(a.hud.sel_rect.is_none(), "no selection rectangle on a page");
    a.release(x + 60.0, y + 60.0);
    typed(&mut a, "Delete\n");
    a.click(x, y);
    typed(&mut a, "\n");
    a.type_text("\u{1b}");
    assert_eq!(a.scene.doc.objects.len(), 2);
    assert!(a.snapped(x, y).is_none());
    let title = |a: &App, k: usize| {
        let at = a.scene.visible_views().iter().position(|v| *v == k);
        a.hud.marks.views[at.unwrap()].1.clone()
    };
    assert_eq!(
        (title(&a, top), title(&a, front)),
        ("Plan".into(), "Front".into())
    );
    typed(&mut a, "Detail 20,20\n");
    let c = a.scene.views[front].camera;
    a.click(c.x0 + 30.0, c.y0 + 60.0);
    assert!(said(&a).contains("pick the corner on the page \"Plan\""));
    assert!(a.doc_prompt.is_some() && details(&a).is_empty());
    let c = a.scene.views[top].camera;
    let p = a.scene.views[top].page().unwrap().pixel(&c, [90.0, 90.0]);
    a.click(p.0, p.1);
    assert_eq!(details(&a).len(), 1);
    // The line is still picked in the viewport beside it.
    let c = a.scene.views[front].camera;
    let p = crate::snap::project(&c, [0.0; 3]).unwrap();
    a.click(p.0, p.1);
    assert_eq!(a.scene.selected.len(), 1);

    a.scene.active = top;
    typed(&mut a, "Layouts Hide\n");
    assert!(a.scene.views[top].page().is_none());
    assert_eq!(title(&a, top), "Top");
}

/// The model view comes back with a command that changes it, and when the page is deleted.
#[test]
fn the_model_comes_back() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    on_a_page(&mut a, "-5,0,0\n5,3,0");
    let shows = |a: &App| a.scene.views[a.scene.active].page().is_some();
    typed(&mut a, "Zoom Extents\n");
    assert!(!shows(&a), "{}", last(&a));
    typed(&mut a, "Layouts Show 1\n");
    assert!(shows(&a));
    typed(&mut a, "Detail 20,20 90,90\n");
    typed(&mut a, "Layouts Delete Plan\n");
    assert!(!shows(&a));
    assert!(
        doc(&a).objects().count() == 1,
        "the detail goes with its page"
    );
    typed(&mut a, "Undo\n");
    assert_eq!(details(&a).len(), 1);
    typed(&mut a, "Layouts Hide\n");
    assert!(last(&a).contains("shows the model already"), "{}", last(&a));
}

/// A new page with a detail is one Undo step.
#[test]
fn a_page_starts_with_a_detail() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    typed(&mut a, "Line\n0,0,0\n50,0,0\n");
    let steps = doc(&a).undo_count();
    typed(&mut a, "Layout InitialDetailCount=1 Plan\n");
    assert_eq!(doc(&a).undo_count(), steps + 1);
    let [d] = &details(&a)[..] else {
        panic!("one detail")
    };
    assert!(near(&d.rect_mm, &[21.0, 21.0, 276.0, 189.0], 1e-6), "{d:?}");
    typed(&mut a, "Undo\n");
    assert!(doc(&a).layouts().is_empty());
    assert_eq!(doc(&a).objects().count(), 1);
}

fn graphics() -> Option<Gpu> {
    let dev = Gpu::new(None, Gpu::instance()).ok();
    if dev.is_none() {
        eprintln!("no adapter: skipped");
    }
    dev
}

/// The picture of the active viewport.
struct Shot {
    width: usize,
    height: usize,
    origin: (f64, f64),
    px: Vec<u8>,
}

impl Shot {
    fn of(a: &App, dev: &Gpu) -> Self {
        let k = a.scene.active;
        let (w, h, px) = a.scene.capture(dev, k).unwrap();
        let c = &a.scene.views[k].camera;
        Shot {
            width: w as usize,
            height: h as usize,
            origin: (c.x0, c.y0),
            px,
        }
    }

    /// Brightness, 0 to 255, at a window pixel; None outside.
    fn at(&self, x: f64, y: f64) -> Option<u32> {
        let (x, y) = ((x - self.origin.0).floor(), (y - self.origin.1).floor());
        if x < 0.0 || y < 0.0 || x as usize >= self.width || y as usize >= self.height {
            return None;
        }
        let i = 4 * (y as usize * self.width + x as usize);
        Some(self.px[i..i + 3].iter().map(|&v| u32::from(v)).sum::<u32>() / 3)
    }

    /// Whether something dark is within a pixel of (x, y).
    fn inked(&self, (x, y): (f64, f64)) -> bool {
        let near = (-1..=1).flat_map(|i| (-1..=1).map(move |j| (f64::from(i), f64::from(j))));
        near.filter_map(|(i, j)| self.at(x + i, y + j))
            .any(|v| v < 140)
    }

    fn paper(&self, (x, y): (f64, f64)) -> bool {
        self.at(x, y) == Some(255)
    }
}

/// The model is drawn inside the detail where its scale puts it, and is cut off at the
/// border, also when the page is so large that the detail does not fit in the viewport.
#[test]
fn a_detail_draws_the_model_at_its_scale() {
    if !hd::opennurbs_available() {
        return;
    }
    let Some(dev) = graphics() else { return };
    let mut a = app();
    // The middle of the model is 0,0; the line leaves the detail on both sides.
    typed(&mut a, "Line\n-20,20,0\n20,20,0\n");
    on_a_page(&mut a, "-100,-50,0\n100,50,0");
    typed(&mut a, "SelNone\n");
    typed(&mut a, "Detail 60,40 160,120 Scale=1\n");
    for (zoom, name) in [(0.0, "the whole page"), (9.0, "a part of the page")] {
        let (x, y) = pixel(&a, [115.0, 80.0]);
        a.wheel(x, y, zoom, 0);
        let shot = Shot::of(&a, &dev);
        // Page point of model point (x, y, 0): the middle of the detail plus (x, y).
        let on_page = |x: f64, y: f64| pixel(&a, [110.0 + x, 80.0 + y]);
        for x in [-4.0, 0.0, 3.0, 7.0] {
            let p = on_page(x, x / 2.0);
            assert!(shot.inked(p), "{name}: the line at {x}: {p:?}");
            assert!(
                shot.paper(on_page(x, x / 2.0 + 4.0)),
                "{name}: beside it at {x}"
            );
        }
        if zoom == 0.0 {
            assert!(shot.inked(on_page(18.0, 20.0)), "the short line");
            assert!(shot.paper(on_page(23.0, 20.0)), "up to its end");
            assert!(shot.inked(on_page(48.0, 24.0)), "up to the border");
            assert!(shot.paper(on_page(54.0, 27.0)), "not outside it");
            assert!(shot.inked(on_page(-50.0, 30.0)), "the border");
            let sheet = a.scene.views[a.scene.active].camera;
            let corner = (sheet.x0 + 2.0, sheet.y0 + 2.0);
            assert!(!shot.paper(corner), "around the sheet");
        }
    }
}

/// A perspective detail draws what its own camera sees.
#[test]
fn a_perspective_detail_draws_through_its_camera() {
    if !hd::opennurbs_available() {
        return;
    }
    let Some(dev) = graphics() else { return };
    let mut a = app();
    on_a_page(&mut a, "-30,-10,0\n40,20,15");
    typed(&mut a, "SelNone\n");
    typed(&mut a, "Detail 40,30 250,180 Projection=Perspective\n");
    let d = details(&a).remove(0);
    let (x, y) = pixel(&a, [145.0, 105.0]);
    for notches in [0.0, 6.0] {
        a.wheel(x, y, notches, 0);
        let shot = Shot::of(&a, &dev);
        let places = match notches {
            // Just before and just after the line's ends too.
            0.0 => vec![-0.05, 0.02, 0.5, 0.98, 1.05],
            _ => vec![0.45, 0.5, 0.55],
        };
        for t in places {
            let p = [-30.0 + 70.0 * t, -10.0 + 30.0 * t, 15.0 * t];
            let off = [0, 1, 2].map(|k| p[k] - d.view.location[k]);
            let dot = |u: [f64; 3], v: [f64; 3]| (0..3).map(|k| u[k] * v[k]).sum::<f64>();
            let (f, u) = (d.view.direction, d.view.up);
            let r = [
                f[1] * u[2] - f[2] * u[1],
                f[2] * u[0] - f[0] * u[2],
                f[0] * u[1] - f[1] * u[0],
            ];
            let [left, right, bottom, top, near, _] = d.view.frustum;
            let on = [dot(off, r), dot(off, u)].map(|v| v * near / dot(off, f));
            let part = [
                (on[0] - left) / (right - left),
                (on[1] - bottom) / (top - bottom),
            ];
            let page = [40.0 + 210.0 * part[0], 30.0 + 150.0 * part[1]];
            let q = pixel(&a, page);
            if !(0.0..=1.0).contains(&t) {
                assert!(shot.paper(q), "{t}: past the end");
                continue;
            }
            assert!(shot.inked(q), "{notches} notches, {t}: {q:?}");
            assert!(
                shot.paper((q.0, q.1 + 9.0)),
                "{notches} notches, {t}: below"
            );
        }
    }
}

/// A clipping plane that names the detail's viewport cuts the model there, and only there.
#[test]
fn a_clipping_plane_cuts_a_detail() {
    if !hd::opennurbs_available() {
        return;
    }
    let Some(dev) = graphics() else { return };
    let mut a = app();
    on_a_page(&mut a, "-40,0,0\n40,0,0");
    typed(&mut a, "SelNone\n");
    typed(&mut a, "Detail 60,40 160,120 Scale=1\n");
    typed(&mut a, "Detail 180,40 280,120 Scale=1\n");
    let page = doc(&a).layouts()[0].id;
    let first = doc(&a).details(page)[0].0;
    // What is right of the model's x = 0 is cut away.
    a.scene.doc.clips.push(crate::special::Clip {
        id: [7; 16],
        equation: [1.0, 0.0, 0.0, 0.0],
        viewports: vec![first.0],
        spares: Vec::new(),
    });
    let shot = Shot::of(&a, &dev);
    let on = |x: f64| pixel(&a, [x, 80.0]);
    assert!(shot.inked(on(90.0)) && shot.paper(on(130.0)), "the first");
    assert!(shot.inked(on(210.0)) && shot.inked(on(250.0)), "the second");
}

/// What another program put on a page is not drawn in the model, and that is said.
#[test]
fn an_object_on_a_page_is_not_in_the_model() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    on_a_page(&mut a, "0,0,0\n10,0,0");
    typed(&mut a, "Line\n0,5,0\n10,5,0\n");
    assert_eq!(a.scene.doc.objects.len(), 2);
    let d = doc(&a);
    let (page, line) = (d.layouts()[0].id, *d.object_ids().last().unwrap());
    let mut of = d.object(line).unwrap().clone();
    of.attributes.page = page;
    let authority = a.history.authority.as_mut().unwrap();
    authority.step("Test", |t| t.replace_object(of)).unwrap();
    let shown = crate::authority::display_cache(&authority.doc).unwrap();
    assert_eq!(shown.objects.len(), 1);
    let left = crate::authority::take_undrawn();
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].0, "object on a layout page");
}

/// Another document has other pages, even when as much was done in it.
#[test]
fn a_page_of_another_document_is_not_shown() {
    if !hd::opennurbs_available() {
        return;
    }
    let with_page = || {
        let mut d = hd::Document::new().unwrap();
        let mut t = d.begin("Layout");
        let id = t.add_layout("Plan", [297.0, 210.0]).unwrap();
        assert!(t.commit());
        (d, id)
    };
    let ((one, page), (other, _)) = (with_page(), with_page());
    assert_eq!(one.revision(), other.revision());
    let mut a = app();
    let k = a.scene.active;
    assert!(a.scene.views[k].show_page(&one, page));
    a.scene.refresh_pages(&one);
    assert!(a.scene.views[k].page().is_some());
    a.scene.refresh_pages(&other);
    assert!(a.scene.views[k].page().is_none());
}

/// Black lines stay visible on the page in the dark theme too.
#[test]
fn a_detail_is_readable_in_the_dark_theme() {
    if !hd::opennurbs_available() {
        return;
    }
    let Some(dev) = graphics() else { return };
    for theme in [ThemeId::Light, ThemeId::Dark] {
        crate::ui::TEST_THEME.with(|t| t.set(Some(theme)));
        let mut a = app();
        on_a_page(&mut a, "-40,0,0\n40,0,0");
        typed(&mut a, "SelNone\n");
        typed(&mut a, "Detail 60,40 160,120 Scale=1\n");
        let shot = Shot::of(&a, &dev);
        let (x, y) = pixel(&a, [110.0, 80.0]);
        let paper = shot.at(x, y + 12.0).unwrap();
        let near = (-1..=1).filter_map(|k| shot.at(x, y + f64::from(k)));
        let most = near.map(|v| v.abs_diff(paper)).max().unwrap();
        assert!(most > 100, "{theme:?}: {most} from {paper}");
        crate::ui::TEST_THEME.with(|t| t.set(None));
    }
}

/// The command is listed, and the Drafting menu has an enabled row for it.
#[test]
fn the_drafting_menu_has_the_row() {
    use narwhal_host_chrome::content::MenuRow;
    assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    fn all<'a>(path: &str, rows: &'a [MenuRow], out: &mut Vec<(String, &'a MenuRow)>) {
        for r in rows {
            let here = format!("{path} > {}", r.label());
            if let MenuRow::Submenu { rows, .. } = r {
                all(&here, rows, out);
            }
            out.push((here, r));
        }
    }
    let mut rows = Vec::new();
    for (title, list) in menus {
        all(title, list, &mut rows);
    }
    let row = rows
        .iter()
        .find(|(p, _)| p == "Drafting > Detail")
        .map(|r| r.1);
    let Some(MenuRow::Item {
        command, enabled, ..
    }) = row
    else {
        panic!("no row Detail");
    };
    assert_eq!((command.as_deref(), *enabled), (Some("detail"), true));
}
