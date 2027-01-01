// SPDX-License-Identifier: GPL-3.0-or-later
//! ImportAnnotationStyles (#1785) as typed: the option, the file, the drawing and Undo.
use super::*;
use crate::app::tests::{app, last, typed};
use crate::document::Geometry;
use std::path::PathBuf;

struct Files(PathBuf);

impl Files {
    /// `mm.3dm` and `inch.3dm`: styles Mech (text height 8), Shop, Default, Blocks.
    fn new(label: &str) -> Self {
        let name = format!("nw styles-{}-{label}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, inches) in [("mm.3dm", false), ("inch.3dm", true)] {
            hd::testing::write_styles_fixture(&dir.join(file), inches).unwrap();
        }
        Files(dir)
    }
    fn named(&self, file: &str) -> String {
        self.0.join(file).display().to_string()
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}

fn heights(a: &App) -> Vec<(String, f64)> {
    let styles = doc(a).dim_styles().iter();
    styles.map(|s| (s.name.clone(), s.text_height)).collect()
}

/// The issue's two checks: a style that is not here is added, a name that is taken keeps
/// this document's style; then the same file with Overwrite=Yes, each its own Undo step.
#[test]
fn styles_are_added_kept_and_overwritten() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("typed");
    let mut a = app();
    let steps = doc(&a).undo_count();
    typed(
        &mut a,
        &format!("ImportAnnotationStyles {}\n", f.named("mm.3dm")),
    );
    let t = a.hud.cmd.transcript().join("\n");
    assert!(
        t.contains("Imported 3 annotation styles: \"Mech\", \"Shop\", \"Default\""),
        "{t}"
    );
    assert!(
        t.contains("arrows are blocks, 1 annotation style: \"Blocks\""),
        "{t}"
    );
    assert_eq!(doc(&a).undo_count(), steps + 1);
    let mm = heights(&a);
    assert_eq!(mm[0], ("Mech".into(), 8.0));

    typed(
        &mut a,
        &format!("ImportAnnotationStyles {}\n", f.named("mm.3dm")),
    );
    assert!(last(&a).contains("Already the same, 3"), "{}", last(&a));
    assert_eq!(doc(&a).undo_count(), steps + 1, "nothing changed: no step");

    typed(
        &mut a,
        &format!("ImportAnnotationStyles {}\n", f.named("inch.3dm")),
    );
    assert!(
        last(&a).contains("Kept (Overwrite=Yes replaces) 3"),
        "{}",
        last(&a)
    );
    assert_eq!((heights(&a), doc(&a).undo_count()), (mm.clone(), steps + 1));

    let line = format!(
        "ImportAnnotationStyles Overwrite=Yes \"{}\"\n",
        f.named("inch.3dm")
    );
    typed(&mut a, &line);
    assert!(last(&a).contains("Replaced 3"), "{}", last(&a));
    assert!((heights(&a)[0].1 - 8.0 * 25.4).abs() < 1e-9);
    assert_eq!(doc(&a).undo_count(), steps + 2);
    typed(&mut a, "Undo\n");
    assert_eq!(heights(&a), mm);
}

/// Asked step by step: the option is shown as it stands, a wrong value asks again, and
/// Enter ends the command.
#[test]
fn the_prompt_shows_the_option_and_takes_the_file() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("asked");
    let mut a = app();
    typed(&mut a, "ImportAnnotationStyles\n");
    assert!(last(&a).contains("Overwrite=No  Browse"), "{}", last(&a));
    typed(&mut a, "Overwrite\n");
    assert!(last(&a).contains("Overwrite=Yes"), "{}", last(&a));
    typed(&mut a, "Overwrite No\n");
    assert!(last(&a).contains("Overwrite=No"), "{}", last(&a));
    typed(&mut a, "Overwrite=maybe\n");
    assert!(a
        .hud
        .cmd
        .transcript()
        .join("\n")
        .contains("Yes or No, not \"maybe\""));
    typed(&mut a, "\n");
    assert!(a.doc_prompt.is_none() && heights(&a).is_empty());

    let path = f.0.join("mm.3dm");
    a.chooser = Some(Box::new(move |r| {
        assert!(r.open && r.filters[0].1 == ["3dm"]);
        Some(path.clone())
    }));
    typed(&mut a, "ImportAnnotationStyles\nBrowse\n");
    assert_eq!(heights(&a).len(), 3);
    let steps = doc(&a).undo_count();
    typed(&mut a, "ImportAnnotationStyles nothing-here.3dm\n");
    assert!(last(&a).contains("cannot read"), "{}", last(&a));
    assert_eq!(doc(&a).undo_count(), steps);
}

/// An annotation drawn in a style that is overwritten is drawn at its new size at once,
/// and at the old one again after Undo.
#[test]
fn what_is_drawn_in_an_overwritten_style_follows() {
    if !hd::opennurbs_available() {
        return;
    }
    let f = Files::new("drawn");
    let mut a = app();
    typed(
        &mut a,
        &format!("ImportAnnotationStyles {}\n", f.named("mm.3dm")),
    );
    let mech = doc(&a).dim_styles()[0].id;
    let authority = a.history.authority.as_mut().unwrap();
    let plane = hd::annotation::AnnotationPlane::WORLD_XY;
    let text = authority
        .step("Text", |t| {
            t.set_current_dim_style(mech)?;
            t.add_text("Note", None, &plane)
        })
        .unwrap();
    a.history.refresh(&mut a.scene.doc).unwrap();
    let drawn = |a: &App| {
        let o = a.scene.doc.objects.iter().find(|o| o.id == text.0).unwrap();
        assert!(matches!(o.geometry, Geometry::Annotation { .. }));
        format!("{:?}", o.geometry)
    };
    let small = drawn(&a);
    let line = format!(
        "ImportAnnotationStyles Overwrite=Yes {}\n",
        f.named("inch.3dm")
    );
    typed(&mut a, &line);
    assert_ne!(drawn(&a), small);
    typed(&mut a, "Undo\n");
    assert_eq!(drawn(&a), small);
}

/// The app lists the command as its own (completion, the shortcut window), and the row the
/// menu table gives it is there and enabled.
#[test]
fn the_drafting_menu_has_the_row() {
    use narwhal_host_chrome::content::MenuRow;
    assert!(crate::app::HOST_RUN_COMMANDS.contains(&"ImportAnnotationStyles"));
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let rows = &menus
        .iter()
        .find(|(title, _)| title == "Drafting")
        .unwrap()
        .1;
    let label = "Import Annotation Styles...";
    let row = rows.iter().find(|r| r.label() == label);
    let Some(MenuRow::Item {
        command, enabled, ..
    }) = row
    else {
        panic!("no row {label}");
    };
    assert_eq!(
        (command.as_deref(), *enabled),
        (Some("importannotationstyles"), true)
    );
}
