// SPDX-License-Identifier: GPL-3.0-or-later
//! Layout and Layouts (#1779, #1780) as typed.
use super::*;
use crate::app::tests::{app, last, typed};

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

fn pages(a: &App) -> Vec<(String, [f64; 2])> {
    let all = doc(a).layouts().iter();
    all.map(|p| (p.name.clone(), p.size_mm.map(|s| (s * 1e6).round() / 1e6)))
        .collect()
}

fn names(a: &App) -> Vec<String> {
    pages(a).into_iter().map(|p| p.0).collect()
}

/// A new A4 page is in the list and in the saved file; each page is one Undo step, and Esc
/// leaves the document as it was.
#[test]
fn a_new_a4_layout_is_listed_saved_and_undone() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    let steps = doc(&a).undo_count();
    typed(&mut a, "Layout\n");
    assert!(
        last(&a).contains("<Page 1>: ( Width=297  Height=210  Units=Millimeters"),
        "{}",
        last(&a)
    );
    a.doc_prompt_cancel();
    assert!(a.doc_prompt.is_none() && last(&a).contains("cancelled"));
    assert_eq!((pages(&a).len(), doc(&a).undo_count()), (0, steps));

    typed(&mut a, "Layout\n\n");
    assert_eq!(pages(&a), [("Page 1".into(), [297.0, 210.0])]);
    assert_eq!(doc(&a).undo_count(), steps + 1);
    typed(&mut a, "Layouts List\n");
    assert!(
        last(&a).contains("1. \"Page 1\", 297 x 210 mm"),
        "{}",
        last(&a)
    );
    let file = std::env::temp_dir().join(format!("nw-layout-{}.3dm", std::process::id()));
    let authority = a.history.authority.as_mut().unwrap();
    authority.doc.save_3dm_copy(&file).unwrap();
    let again = hd::Document::open_3dm(&file).unwrap();
    std::fs::remove_file(&file).ok();
    assert_eq!(again.layouts()[0].name, "Page 1");
    assert_eq!(again.layouts()[0].size_mm, [297.0, 210.0]);
    typed(&mut a, "Undo\n");
    assert!(pages(&a).is_empty());
    typed(&mut a, "Redo\n");
    assert_eq!(names(&a), ["Page 1"]);
}

/// The options in every spelling; what is wrong asks again and adds nothing.
#[test]
fn the_size_units_and_name_are_typed() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    typed(&mut a, "Layout Width=420 Height 297 Sheet A\n");
    typed(&mut a, "Layout Units=Inches Width=11 Height=8.5 Letter\n");
    let two = [
        ("Sheet A".to_string(), [420.0, 297.0]),
        ("Letter".to_string(), [279.4, 215.9]),
    ];
    assert_eq!(pages(&a), two);
    typed(&mut a, "Layout\nWidth\n");
    assert!(last(&a).contains("Width <297>:"), "{}", last(&a));
    typed(&mut a, "594\n");
    assert!(last(&a).contains("Width=594"), "{}", last(&a));
    typed(&mut a, "Units=Centimeters\n");
    assert!(last(&a).contains("Width=59.4  Height=21"), "{}", last(&a));
    let said = |a: &App| a.hud.cmd.transcript().join("\n");
    typed(&mut a, "Height=-3\n");
    assert!(said(&a).contains("Height is a number above 0"));
    typed(&mut a, "InitialDetailCount=4\n");
    assert!(said(&a).contains("more than one detail is not implemented yet"));
    typed(&mut a, "sheet a\n");
    assert!(said(&a).contains("there is a layout \"sheet a\" already"));
    assert!(a.doc_prompt.is_some());
    assert_eq!(pages(&a), two);
    typed(&mut a, "InitialDetailCount=0 Long\n");
    assert_eq!(pages(&a)[2], ("Long".into(), [594.0, 210.0]));
    assert!(a.doc_prompt.is_none());
}

/// Each change by name or number, on one line or asked for, is one Undo step.
#[test]
fn layouts_are_renamed_moved_copied_and_deleted() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    typed(&mut a, "Layouts List\n");
    assert!(last(&a).contains("no layouts"), "{}", last(&a));
    assert!(a.doc_prompt.is_none());
    for name in ["Plan", "Section", "Roof"] {
        typed(&mut a, &format!("Layout {name}\n"));
    }
    let steps = doc(&a).undo_count();
    typed(&mut a, "Layouts\n");
    assert!(last(&a).contains("choose List, Rename, Move, Copy, Delete, Show, Hide"));
    typed(&mut a, "Rename\n");
    assert!(last(&a).contains("(Plan, Section, Roof)"), "{}", last(&a));
    typed(&mut a, "plan\nroof\n");
    assert!(a.doc_prompt.is_some(), "the name is taken: asked again");
    typed(&mut a, "Ground Floor\n");
    assert_eq!(names(&a), ["Ground Floor", "Section", "Roof"]);
    assert_eq!(doc(&a).undo_count(), steps + 1);
    typed(&mut a, "Undo\n");
    assert_eq!(names(&a), ["Plan", "Section", "Roof"]);
    typed(&mut a, "Layouts Rename Plan->Ground Floor\n");
    typed(&mut a, "Layouts Move 3->1\n");
    assert_eq!(names(&a), ["Roof", "Ground Floor", "Section"]);
    typed(&mut a, "Layouts Copy Ground Floor\n");
    assert_eq!(
        names(&a),
        ["Roof", "Ground Floor", "Ground Floor (2)", "Section"]
    );
    typed(&mut a, "Layouts Delete roof\n");
    assert_eq!(names(&a), ["Ground Floor", "Ground Floor (2)", "Section"]);
    assert_eq!(doc(&a).undo_count(), steps + 4);
    typed(&mut a, "Layouts Delete Attic\n");
    assert!(last(&a).contains("no layout \"Attic\""), "{}", last(&a));
    typed(&mut a, "Layouts Move 1->9\n");
    assert!(a
        .hud
        .cmd
        .transcript()
        .join("\n")
        .contains("a place is 1 to 3"));
    a.doc_prompt_cancel();
    assert_eq!(doc(&a).undo_count(), steps + 4);
}

/// The only page comes back with Undo.
#[test]
fn deleting_the_only_layout_is_undone() {
    if !hd::opennurbs_available() {
        return;
    }
    let mut a = app();
    typed(&mut a, "Layout Only\n");
    assert_eq!(names(&a), ["Only"]);
    let before = doc(&a).layouts().to_vec();
    typed(&mut a, "Layouts Delete Only\n");
    assert!(names(&a).is_empty());
    typed(&mut a, "Undo\n");
    assert_eq!(doc(&a).layouts(), before);
}

/// The panes of the app are saved beside the pages of a file, never over them.
#[test]
fn a_save_keeps_the_pages_of_the_opened_file() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("nw-layout-keep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (src, out) = (dir.join("pages.3dm"), dir.join("out.3dm"));
    hd::testing::write_layout_fixture(&src).unwrap();
    let mut file = hd::Document::open_3dm(&src).unwrap();
    file.set_viewport_views(app().scene.document_views());
    file.save_3dm_copy(&out).unwrap();
    let table = hd::testing::view_table(&out).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let kept = table.iter().filter(|l| l.starts_with("page ")).count();
    assert_eq!((kept, table.len() > 2), (2, true), "{table:?}");
    assert!(table[0].starts_with("model "), "{table:?}");
}

/// The app lists both commands as its own (completion, the shortcut window), and the row the
/// menu table gives Layouts is there and enabled.
#[test]
fn the_drafting_menu_has_the_row() {
    use narwhal_host_chrome::content::MenuRow;
    for name in [LAYOUT, LAYOUTS] {
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&name), "{name}");
    }
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let rows = &menus
        .iter()
        .find(|(title, _)| title == "Drafting")
        .unwrap()
        .1;
    let row = rows.iter().find(|r| r.label() == "Layouts");
    let Some(MenuRow::Item {
        command, enabled, ..
    }) = row
    else {
        panic!("no row Layouts");
    };
    assert_eq!((command.as_deref(), *enabled), (Some("layouts"), true));
}
