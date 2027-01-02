// SPDX-License-Identifier: GPL-3.0-or-later
//! ReadViewportsFromFile (#99) as typed and with the file dialog: both kinds of file, what
//! is left out, what is refused.
use super::*;
use crate::app::file_dialogs::tests::{chooser_app, scratch};
use crate::app::tests::{app, last, typed};
use crate::app::undo_every_command_tests::{difference, state};
use std::path::PathBuf;

const INCHES: i32 = 1;
const OVERLAP: i32 = 2;
const PAGE_ONLY: i32 = 4;
const MAXIMIZED: i32 = 8;
const PAGE_ACTIVE: i32 = 16;
const BAD_CAMERA: i32 = 32;
const BAD_PLANE: i32 = 64;

/// A new folder, gone with this.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        Dir(scratch(&format!("viewports-{tag}")))
    }
    fn fixture(&self, name: &str, kind: i32) -> String {
        hd::testing::write_viewports_fixture(&self.0.join(name), kind).unwrap();
        self.named(name)
    }
    fn named(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn doc(a: &mut App) -> &mut hd::Document {
    &mut a.history.authority.as_mut().unwrap().doc
}

fn near(a: &[f64], b: &[f64], tolerance: f64) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() <= tolerance)
}

fn read(a: &mut App, file: &str) -> String {
    typed(a, &format!("{NAME} {file}\n"));
    last(a)
}

/// Half the width and height that the camera shows at `depth`.
fn shown(c: &Camera, depth: f64) -> [f64; 2] {
    let unit = c.units_per_pixel_at(depth);
    [c.width * unit / 2.0, c.height * unit / 2.0]
}

/// The camera shows `half` at `depth`, and no more than needed for it.
fn frames(c: &Camera, depth: f64, half: [f64; 2]) -> bool {
    let s = shown(c, depth);
    let ratio = [s[0] / half[0], s[1] / half[1]];
    ratio.iter().all(|r| *r > 0.98) && ratio.iter().any(|r| *r < 1.02)
}

/// Layout pages are no viewports: those of the file stay there, this model keeps its own.
#[test]
fn layout_pages_stay_where_they_are() {
    if !hd::opennurbs_available() {
        return;
    }
    let pages = |d: &hd::Document| -> Vec<String> {
        let names = d.layouts().iter().map(|p| p.name.clone());
        names.collect()
    };
    let names = |a: &App| -> Vec<String> { a.scene.views.iter().map(|v| v.name.clone()).collect() };
    let dir = Dir::new("pages");
    let file = dir.fixture("views.3dm", PAGE_ACTIVE);
    let theirs = hd::Document::open_3dm(file.as_ref()).unwrap();
    assert_eq!(pages(&theirs), ["Sheet"]);
    let mut a = app();
    typed(&mut a, "Layout Mine\n");
    assert_eq!(pages(doc(&mut a)), ["Mine"]);
    let said = read(&mut a, &file);
    assert!(said.contains(": 3 viewports from"), "{said}");
    assert_eq!(names(&a), ["Plan", "Iso", "Section"]);
    assert_eq!(a.scene.active, 0, "the active page is not read");
    assert_eq!(pages(doc(&mut a)), ["Mine"]);

    // The same out of a model saved here, which has a page and a viewport layout.
    for kind in ["narwhal", "3dm"] {
        let saved = dir.named(&format!("mine.{kind}"));
        typed(&mut a, &format!("SaveAs {saved}\n"));
        let mut b = app();
        let said = read(&mut b, &saved);
        assert!(said.contains(": 3 viewports from"), "{kind}: {said}");
        assert_eq!(names(&b), ["Plan", "Iso", "Section"], "{kind}");
        assert!(pages(doc(&mut b)).is_empty(), "{kind}");
        typed(&mut b, &format!("Open {saved}\n"));
        assert_eq!(pages(doc(&mut b)), ["Mine"], "{kind}: {}", last(&b));
    }
}

/// Another application's file: three viewports with their places, names, cameras,
/// projections, modes and planes; the page, the object and the layer stay out.
#[test]
fn another_applications_viewports_are_read() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("other");
    let file = dir.fixture("views.3dm", 0);
    let bytes = std::fs::read(&file).unwrap();
    let mut a = app();
    typed(&mut a, "Line\nw0,0,0\nw3,4,0\nSelAll\n");
    let steps = doc(&mut a).undo_count();
    let layers = doc(&mut a).layers().len();
    let said = read(&mut a, &file);
    assert_eq!(
        said,
        "ReadViewportsFromFile: 3 viewports from \"views.3dm\": \"Plan\", \"Iso\", \"Section\". \
         display mode not known here, Shaded stays: \"Iso\""
    );
    let s = &a.scene;
    let names: Vec<&str> = s.views.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["Plan", "Iso", "Section"]);
    let places = [
        [0.0, 0.0, 0.4, 1.0],
        [0.4, 0.0, 1.0, 0.6],
        [0.4, 0.6, 1.0, 1.0],
    ];
    assert!(s.rects.iter().zip(places).all(|(r, p)| near(r, &p, 1e-9)));
    let modes: Vec<Mode> = s.views.iter().map(|v| v.mode).collect();
    assert_eq!(modes, [Mode::Wireframe, Mode::Shaded, Mode::Ghosted]);
    assert_eq!((s.active, s.maximized), (2, false));
    assert!(s.views[0].camera.width < s.views[1].camera.width);

    let [plan, iso, section] = [0, 1, 2].map(|k| s.views[k].camera);
    assert!(plan.parallel && !iso.parallel && section.parallel);
    assert!(near(&plan.forward(), &[0.0, 0.0, -1.0], 1e-9));
    assert!(near(&plan.view_axes()[1], &[0.0, 1.0, 0.0], 1e-9));
    assert!(near(&plan.target[..2], &[10.0, 20.0], 1e-9));
    assert!(frames(&plan, 1.0, [20.0, 40.0]), "{:?}", shown(&plan, 1.0));
    assert!(near(&iso.eye(), &[30.0, -40.0, 50.0], 1e-9));
    assert!(near(&iso.target, &[0.0, 0.0, 50.0], 1e-9));
    assert!(near(&iso.forward(), &[-0.6, 0.8, 0.0], 1e-9));
    assert!(frames(&iso, 1.0, [0.5, 0.25]), "{:?}", shown(&iso, 1.0));
    assert!(near(&section.target, &[10.0, 0.0, 5.0], 1e-9));
    assert!(near(&section.forward(), &[0.0, 1.0, 0.0], 1e-9));
    assert!(frames(&section, 1.0, [60.0, 20.0]));
    let plane = [1.0, 2.0, 3.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0];
    assert!(near(section.cplane.as_flattened(), &plane, 1e-12));
    assert!(near(&plan.cplane[0], &[0.0; 3], 1e-12));
    assert_eq!(a.runner.cplane.origin, [1.0, 2.0, 3.0], "commands use it");

    assert_eq!(a.scene.selected_ids().len(), 1, "the selection stays");
    let d = doc(&mut a);
    assert_eq!(d.objects().count(), 1);
    assert_eq!(d.layers().len(), layers);
    assert_eq!(d.undo_count(), steps, "no Undo step");
    assert_eq!(std::fs::read(&file).unwrap(), bytes, "only read");
}

/// Lengths become this model's; angles and directions stay.
#[test]
fn a_file_in_other_units_is_converted() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("units");
    let mut a = app();
    let said = read(&mut a, &dir.fixture("inch.3dm", INCHES));
    assert!(said.contains("3 viewports"), "{said}");
    let [plan, iso, section] = [0, 1, 2].map(|k| a.scene.views[k].camera);
    assert!(near(&plan.target[..2], &[254.0, 508.0], 1e-9));
    assert!(frames(&plan, 1.0, [508.0, 1016.0]));
    assert!(near(&iso.eye(), &[762.0, -1016.0, 1270.0], 1e-6));
    assert!(frames(&iso, 1.0, [0.5, 0.25]), "the angle of view stays");
    assert!(near(&section.cplane[0], &[25.4, 50.8, 76.2], 1e-9));
    assert!(near(&section.cplane[1], &[1.0, 0.0, 0.0], 1e-12));
}

/// Viewports that overlap are arranged evenly, and a maximized one stays so.
#[test]
fn overlapping_and_maximized_viewports() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("places");
    let mut a = app();
    let said = read(&mut a, &dir.fixture("overlap.3dm", OVERLAP));
    assert!(
        said.contains("their places do not cover the view area: arranged evenly"),
        "{said}"
    );
    assert_eq!(a.scene.rects, layout::even(3));
    let said = read(&mut a, &dir.fixture("max.3dm", MAXIMIZED));
    assert!(!said.contains("evenly"), "{said}");
    assert_eq!((a.scene.active, a.scene.maximized), (2, true));
    assert_eq!(a.scene.views[2].camera.width, a.scene.area[2]);
    typed(&mut a, "MaxViewport\n");
    assert!(near(&a.scene.rects[0], &[0.0, 0.0, 0.4, 1.0], 1e-9));
}

/// Files of this program, both kinds: the layout comes back as it was saved, over planes
/// that the reading model had set itself.
#[test]
fn a_saved_layout_comes_back_from_both_kinds_of_file() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("own");
    let mut a = app();
    typed(&mut a, "4View\nSetActiveViewport Front\n");
    typed(&mut a, "SplitViewportVertical\nCPlane World Right\n");
    a.scene.views[1].mode = Mode::Ghosted;
    a.scene.views[0].camera.target = [7.0, 8.0, 9.0];
    a.scene.views[0].camera.distance = 33.0;
    let saved = a.scene.layout_json();
    assert_eq!(a.scene.views.len(), 5);
    for name in ["own.narwhal", "own.3dm"] {
        typed(&mut a, &format!("SaveAs {}\n", dir.named(name)));
        let mut b = app();
        typed(&mut b, "4View\nCPlane World Front\n");
        assert!(doc(&mut b).viewport_cplanes().is_some());
        assert_ne!(b.scene.layout_json(), saved);
        let said = read(&mut b, &dir.named(name));
        assert!(said.contains("5 viewports from"), "{name}: {said}");
        b.sync();
        assert_eq!(b.scene.layout_json(), saved, "{name}");
        // What is set next is set on the new viewports.
        let others: Vec<_> = b.scene.views.iter().map(|v| v.camera.cplane).collect();
        typed(&mut b, "CPlane World Top\n");
        let k = b.scene.active;
        for (i, v) in b.scene.views.iter().enumerate() {
            assert_eq!(v.camera.cplane != others[i], i == k, "{name}: pane {i}");
        }
    }
}

/// The model's planes after its own CPlane edits are those of the file, not the layout's.
#[test]
fn the_planes_set_in_the_file_are_the_current_ones() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("planes");
    let mut a = app();
    typed(&mut a, "4View\nCPlane World Right\n");
    let k = a.scene.active;
    let set = a.scene.views[k].camera.cplane;
    typed(&mut a, &format!("SaveAs {}\n", dir.named("a.narwhal")));
    let mut file = hd::Document::open_narwhal(&dir.0.join("a.narwhal")).unwrap();
    let mut json: serde_json::Value =
        serde_json::from_str(file.viewport_layout().unwrap()).unwrap();
    json["views"][k]["cplane"] = json["views"][0]["cplane"].clone();
    file.set_viewport_layout(&json.to_string());
    file.save_narwhal(&dir.0.join("b.narwhal")).unwrap();
    let mut b = app();
    read(&mut b, &dir.named("b.narwhal"));
    assert_eq!(b.scene.views[k].camera.cplane, set);
}

/// A construction plane that goes with an object (MPlane) belonged to a viewport that is
/// gone: the one in its place keeps the file's plane when that object moves.
#[test]
fn a_plane_that_went_with_an_object_does_not_come_back() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("mplane");
    let file = dir.named("a.3dm");
    let mut w = app();
    typed(&mut w, &format!("4View\nSaveAs {file}\n"));
    let mut a = app();
    typed(&mut a, "4View\nLine\n0,0\n9,0\n");
    let (k, line) = (a.scene.active, doc(&mut a).object_ids()[0]);
    a.scene.reselect(&[line.0]);
    a.sync();
    typed(&mut a, "MPlane\nw4,1,1\nw4,2,1\nw4,1,3\n");
    assert_eq!(doc(&mut a).viewport_mplane(k).unwrap().0, line);
    assert_eq!(a.scene.views[k].camera.cplane[0], [4.0, 1.0, 1.0]);
    let said = read(&mut a, &file);
    assert!(said.contains("4 viewports from"), "{said}");
    for pane in 0..4 {
        assert!(doc(&mut a).viewport_mplane(pane).is_none(), "{pane}");
    }
    let planes: Vec<_> = a.scene.views.iter().map(|v| v.camera.cplane).collect();
    assert_eq!(planes[k][0], [0.0; 3]);
    a.scene.reselect(&[line.0]);
    a.sync();
    typed(&mut a, "Move\nw0,0,0\nw10,0,0\n");
    for (v, plane) in a.scene.views.iter().zip(planes) {
        assert_eq!(v.camera.cplane, plane, "{}", v.name);
    }
}

/// Each refusal names the file and the reason, and the viewports stay.
#[test]
fn what_cannot_be_read_changes_nothing() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("refused");
    std::fs::write(dir.0.join("text.3dm"), "not a model").unwrap();
    std::fs::write(dir.0.join("text.narwhal"), "not a project").unwrap();
    dir.fixture("page.3dm", PAGE_ONLY);
    dir.fixture("renamed.narwhal", 0);
    let layout = |name: &str, change: &dyn Fn(&mut serde_json::Value)| {
        let mut a = app();
        typed(&mut a, "4View\n");
        typed(&mut a, &format!("SaveAs {}\n", dir.named("good.3dm")));
        let mut file = hd::Document::open_3dm(&dir.0.join("good.3dm")).unwrap();
        let mut json = serde_json::from_str(file.viewport_layout().unwrap()).unwrap();
        change(&mut json);
        file.set_viewport_layout(&json.to_string());
        file.save_3dm(&dir.0.join(name)).unwrap();
    };
    layout("damaged.3dm", &|j| {
        j["views"][1]["distance"] = (-1.0).into()
    });
    layout("plane.3dm", &|j| {
        j["views"][3]["cplane"][1] = [0.0, 0.0, 0.0].into()
    });
    layout("many.3dm", &|j| {
        let one = j["views"][0].clone();
        j["views"] = vec![one; 65].into();
    });
    let mut a = app();
    typed(&mut a, "4View\nCPlane World Right\n");
    a.scene.views[1].camera.distance = 12.5;
    let (before, planes) = (a.scene.layout_json(), doc(&mut a).viewport_cplanes());
    for (name, why) in [
        ("none.3dm", "cannot be read"),
        ("text.3dm", "cannot be read"),
        ("text.narwhal", "cannot be read"),
        ("renamed.narwhal", "cannot be read"),
        ("page.3dm", "it has no viewports"),
        ("damaged.3dm", "viewport layout: unsupported or malformed"),
        (
            "plane.3dm",
            "the construction plane of one of its viewports is not valid",
        ),
        ("many.3dm", "it has 65 viewports, more than 64"),
    ] {
        let said = read(&mut a, &dir.named(name));
        let start = format!("{NAME}: \"{}\": {why}", dir.named(name));
        assert!(said.starts_with(&start), "{said}");
        assert_eq!(a.scene.layout_json(), before, "{name}");
        assert_eq!(doc(&mut a).viewport_cplanes(), planes, "{name}");
    }
}

/// A file that is refused only after some of its viewports were taken leaves everything
/// else as it was too: the document with its reserved texts, Undo and Redo, the selection,
/// the plane commands use, each viewport's own settings and the display of the objects.
#[test]
fn a_refusal_halfway_leaves_everything_as_it_was() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("halfway");
    dir.fixture("camera.3dm", BAD_CAMERA);
    dir.fixture("plane.3dm", BAD_PLANE);
    let layout = |name: &str, change: &dyn Fn(&mut serde_json::Value)| {
        let mut w = app();
        typed(&mut w, "3View\n");
        typed(&mut w, &format!("SaveAs {}\n", dir.named("good.3dm")));
        let mut file = hd::Document::open_3dm(&dir.0.join("good.3dm")).unwrap();
        let mut json: serde_json::Value =
            serde_json::from_str(file.viewport_layout().unwrap()).unwrap();
        // Much closer than this model's: its display would be built again.
        for v in json["views"].as_array_mut().unwrap() {
            v["distance"] = 0.5.into();
        }
        change(&mut json);
        file.set_viewport_layout(&json.to_string());
        file.save_3dm(&dir.0.join(name)).unwrap();
    };
    layout("layout-camera.3dm", &|j| {
        j["views"][2]["rotation"] = [0.0].into()
    });
    layout("layout-plane.3dm", &|j| {
        j["views"][2]["cplane"][1] = [0.0, 0.0, 0.0].into()
    });
    layout("layout-many.3dm", &|j| {
        let one = j["views"][0].clone();
        j["views"] = vec![one; 65].into();
    });
    let files = [
        ("camera.3dm", "the camera of its viewport \"Section\""),
        ("plane.3dm", "the construction plane of one"),
        ("layout-camera.3dm", "viewport layout: unsupported"),
        ("layout-plane.3dm", "the construction plane of one"),
        ("layout-many.3dm", "it has 65 viewports"),
    ];
    // Without and with a CPlane edit: only then the document keeps the planes. And with a
    // plane that goes with an object.
    let mplane = "SelCircle\nMPlane\nw4,1,1\nw4,2,1\nw4,1,3\n";
    for edit in ["", "CPlane World Right\n", mplane] {
        let mut a = app();
        typed(&mut a, "4View\nCircle\n0,0\n5\nLine\n0,0\n9,0\n");
        typed(&mut a, edit);
        let linked = (0..4).any(|k| doc(&mut a).viewport_mplane(k).is_some());
        assert_eq!(linked, edit == mplane);
        typed(
            &mut a,
            "Line\n0,0\n0,9\nUndo\nLockViewport\nMaxViewport\nSelAll\n",
        );
        a.scene.views[2].grid.minor_spacing = 2.5;
        a.scene.views[0].shade_selected = true;
        a.sync();
        let kept = |a: &mut App| {
            let d = doc(a);
            let of_document = format!(
                "{:?}",
                (
                    d.document_text_entries(),
                    d.viewport_cplanes(),
                    d.undo_count(),
                    d.redo_count(),
                    d.is_modified(),
                )
            );
            let s = &a.scene;
            let viewports = (s.views.clone(), s.rects.clone(), s.active, s.maximized);
            let display = (s.shaded_generation, s.wire_ppu, s.ui_tessellations);
            let plane = format!("{:?}", a.runner.cplane);
            (of_document, viewports, display, plane, s.selected_ids())
        };
        let (before, model) = (kept(&mut a), state(&a));
        assert_eq!(before.4.len(), 2, "selected");
        assert_eq!(doc(&mut a).redo_count(), 1);
        for (name, why) in files {
            let said = read(&mut a, &dir.named(name));
            assert!(said.contains(why), "{name}: {said}");
            assert_eq!(kept(&mut a), before, "{name}");
            assert_eq!(difference(&model, &state(&a)), None, "{name}");
        }
        // And what was undone can still be done again.
        typed(&mut a, "Redo\n");
        assert_eq!(doc(&mut a).objects().count(), 3);
    }
}

/// Without a dialog the file is asked for; Esc and Enter end it.
#[test]
fn the_file_is_asked_for() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("asked");
    let file = dir.fixture("my views.3dm", 0);
    let mut a = app();
    let before = a.scene.layout_json();
    for end in ["\u{1b}", "\n"] {
        typed(&mut a, &format!("{NAME}\n"));
        assert!(a.prompt().contains(QUESTION), "{}", a.prompt());
        match end {
            "\n" => typed(&mut a, end),
            _ => {
                a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
            }
        }
        assert_eq!(last(&a), "ReadViewportsFromFile cancelled");
        assert_eq!(a.scene.layout_json(), before);
        assert!(!a.prompt().contains(QUESTION));
    }
    typed(&mut a, &format!("{NAME}\n\"{file}\"\n"));
    assert!(last(&a).contains("3 viewports"), "{}", last(&a));
    assert_eq!(a.scene.views.len(), 3);
}

/// The dialog offers both kinds of file; Cancel changes nothing.
#[test]
fn the_dialog_chooses_the_file() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = Dir::new("dialog");
    dir.fixture("views.3dm", 0);
    let (mut a, asked) = chooser_app(vec![None, Some(dir.0.join("views.3dm"))]);
    let before = a.scene.layout_json();
    typed(&mut a, &format!("{NAME}\n"));
    assert_eq!(last(&a), "ReadViewportsFromFile cancelled");
    assert_eq!(a.scene.layout_json(), before);
    typed(&mut a, &format!("{NAME}\n"));
    assert!(last(&a).contains("3 viewports"), "{}", last(&a));
    assert_eq!(a.scene.views.len(), 3);
    let asked = asked.borrow();
    assert_eq!(asked.len(), 2);
    assert!(asked[0].open);
    assert_eq!(asked[0].title, "Read Viewports from File");
    assert_eq!(asked[0].filters[0].1, ["narwhal", "3dm"]);
}

/// The View menu row, the toolbar button, the help line and the typed name.
#[test]
fn it_has_its_menu_row_and_button() {
    use narwhal_host_chrome::content::MenuRow;
    let mut a = app();
    a.enable_chrome().unwrap();
    let key = NAME.to_ascii_lowercase();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let view = &menus.iter().find(|m| m.0 == "View").unwrap().1;
    let rows = view.iter().find_map(|r| match r {
        MenuRow::Submenu { label, rows, .. } if label == "Camera and Viewports" => Some(rows),
        _ => None,
    });
    assert!(rows.unwrap().iter().any(|r| matches!(r,
        MenuRow::Item { label, command: Some(c), enabled: true, .. }
            if label == "Read Viewports from File" && *c == key)));
    assert!(a.toolbar_label(&key).is_some(), "toolbar");
    assert!(crate::help_lines::help_line(NAME).is_some(), "help");
    a.run_chrome_command(&key);
    assert!(a.prompt().contains(QUESTION), "{}", a.prompt());
}
