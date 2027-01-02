// SPDX-License-Identifier: GPL-3.0-or-later
//! LayoutProperties (#98) as typed.
use super::*;
use crate::app::tests::{app, last, typed};

fn doc(a: &App) -> &hd::Document {
    &a.history.authority.as_ref().unwrap().doc
}
fn pages(a: &App) -> Vec<(String, [f64; 2])> {
    let all = doc(a).layouts().iter();
    all.map(|p| (p.name.clone(), p.size_mm)).collect()
}
fn page(name: &str, size: [f64; 2]) -> (String, [f64; 2]) {
    (name.into(), size)
}
fn heard(a: &App, text: &str) -> bool {
    a.hud.cmd.transcript().iter().any(|l| l.contains(text))
}
/// An app with the layouts `names`, all A4 landscape, and its number of Undo steps.
fn with(names: &[&str]) -> (App, usize) {
    let mut a = app();
    for n in names {
        typed(&mut a, &format!("Layout {n}\n"));
    }
    let steps = doc(&a).undo_count();
    (a, steps)
}
const A4: [f64; 2] = [297.0, 210.0];

/// The prompts: the page, then its properties as options until Enter. One Undo step changes
/// them all; the other page stays.
#[test]
fn a_layout_gets_another_name_and_size_in_one_undo_step() {
    if !hd::opennurbs_available() {
        return;
    }
    let (mut a, steps) = with(&["Plan", "Roof"]);
    let before = doc(&a).layouts().to_vec();
    typed(&mut a, "LayoutProperties\n");
    assert!(
        last(&a).contains("Layout to change, by name or number (Plan, Roof):"),
        "{}",
        last(&a)
    );
    typed(&mut a, "Attic\n");
    assert!(heard(&a, "no layout \"Attic\"") && a.doc_prompt.is_some());
    typed(&mut a, "2\n");
    let options = "( Name=Roof  Width=297  Height=210  Units=Millimeters  Orientation=Landscape )";
    assert!(last(&a).contains(options), "{}", last(&a));
    typed(&mut a, "Width\n");
    assert!(last(&a).contains("Width <297>:"), "{}", last(&a));
    typed(&mut a, "420\n");
    typed(&mut a, "Height=594 Name=Roof and Attic\n");
    let options =
        "( Name=Roof and Attic  Width=420  Height=594  Units=Millimeters  Orientation=Portrait )";
    assert!(last(&a).contains(options), "{}", last(&a));
    assert_eq!(
        (doc(&a).layouts(), doc(&a).undo_count()),
        (&before[..], steps),
        "nothing happens before Enter"
    );
    typed(&mut a, "\n");
    assert!(a.doc_prompt.is_none());
    let said = "LayoutProperties: \"Roof\" is now \"Roof and Attic\", 420 x 594 mm";
    assert_eq!(last(&a), said);
    let after = [page("Plan", A4), page("Roof and Attic", [420.0, 594.0])];
    assert_eq!(pages(&a), after);
    assert_eq!(doc(&a).layouts()[1].id, before[1].id);
    assert_eq!(doc(&a).undo_count(), steps + 1);
    typed(&mut a, "Undo\n");
    assert_eq!(doc(&a).layouts(), before);
    typed(&mut a, "Redo\n");
    assert_eq!(pages(&a), after);
}

/// Answers behind the command are applied at once. Units change how the size is read and
/// shown, never the page; the only layout needs no name.
#[test]
fn the_answers_are_typed_on_one_line() {
    if !hd::opennurbs_available() {
        return;
    }
    let (mut a, steps) = with(&["Ground Floor"]);
    typed(
        &mut a,
        "LayoutProperties Units=Inches Width=11 Height=8.5\n",
    );
    let [w, h] = pages(&a)[0].1;
    assert!((w - 279.4).abs() < 1e-9 && (h - 215.9).abs() < 1e-9);
    assert!(a.doc_prompt.is_none());
    typed(
        &mut a,
        "LayoutProperties ground floor Orientation=portrait\n",
    );
    assert_eq!(pages(&a), [page("Ground Floor", [h, w])]);
    typed(&mut a, "LayoutProperties 1 Orientation=Landscape\n");
    assert_eq!(pages(&a), [page("Ground Floor", [w, h])]);
    assert_eq!(doc(&a).undo_count(), steps + 3);

    typed(&mut a, "LayoutProperties\nUnits=Centimeters\n");
    assert!(
        last(&a).contains("Width=27.94  Height=21.59  Units=Centimeters"),
        "{}",
        last(&a)
    );
    typed(&mut a, "\n");
    assert!(last(&a).contains("is as it was"), "{}", last(&a));
    typed(&mut a, "LayoutProperties Orientation=Landscape\n");
    assert!(last(&a).contains("is as it was"), "{}", last(&a));
    assert_eq!(pages(&a), [page("Ground Floor", [w, h])]);
    assert_eq!(doc(&a).undo_count(), steps + 3, "no step without a change");
    // Its own name in other letters is a change.
    typed(&mut a, "LayoutProperties Name=GROUND FLOOR\n");
    assert_eq!(pages(&a), [page("GROUND FLOOR", [w, h])]);
}

/// What is wrong is named and changes nothing, not even the good options beside it.
#[test]
fn wrong_values_are_refused_by_name() {
    if !hd::opennurbs_available() {
        return;
    }
    let (mut a, steps) = with(&["Plan", "Roof"]);
    let before = pages(&a);
    typed(&mut a, "LayoutProperties Plan\n");
    for (line, says) in [
        ("Width=420 Height=0", "Height is above 0 and at most 100 m"),
        ("Width=-5", "Width is above 0 and at most 100 m"),
        ("Width=100001", "Width is above 0 and at most 100 m"),
        ("Width=wide", "Width is above 0 and at most 100 m"),
        ("Height=nan", "Height is above 0 and at most 100 m"),
        ("Orientation=Square", "Orientation is Portrait or Landscape"),
        ("Margins=5", "unknown option \"Margins=5\""),
    ] {
        typed(&mut a, &format!("{line}\n"));
        assert!(heard(&a, says), "{line}: {}", last(&a));
        let shown = "( Name=Plan  Width=297  Height=210 ";
        assert!(last(&a).contains(shown), "{line}: {}", last(&a));
    }
    typed(&mut a, "Units=Parsnips\n");
    assert!(last(&a).contains("Units=Millimeters"), "{}", last(&a));
    for (name, says) in [
        ("roof", "there is a layout \"roof\" already"),
        ("", "a layout needs a name"),
    ] {
        typed(&mut a, &format!("Width=420 Name={name}\n\n"));
        assert!(heard(&a, says), "{name}: {}", last(&a));
        assert!(a.doc_prompt.is_some(), "asked again");
    }
    assert_eq!((pages(&a), doc(&a).undo_count()), (before.clone(), steps));
    a.doc_prompt_cancel();
    assert_eq!(last(&a), "LayoutProperties cancelled");
    typed(&mut a, "LayoutProperties Width=420\n");
    assert!(heard(&a, "name the layout first"));
    typed(&mut a, "\n");
    assert!(a.doc_prompt.is_none());
    assert_eq!((pages(&a), doc(&a).undo_count()), (before, steps));

    let (mut a, _) = with(&[]);
    typed(&mut a, "LayoutProperties\n");
    assert!(last(&a).contains("the document has no layouts"));
    assert!(a.doc_prompt.is_none());
}

/// A layout of an opened file with something on it is changed too, and says what stays.
#[test]
fn a_layout_with_objects_keeps_them() {
    if !hd::opennurbs_available() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("nw-layout-props-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (src, out) = (dir.join("pages.3dm"), dir.join("out.3dm"));
    hd::testing::write_layout_fixture(&src).unwrap();
    let mut a = app();
    typed(&mut a, &format!("Open {}\n", src.display()));
    assert_eq!(pages(&a)[0], page("Sheet A", [420.0, 297.0]));
    typed(&mut a, "LayoutProperties Sheet A Width=594 Height=420\n");
    assert!(
        last(&a)
            .ends_with("594 x 420 mm; its 1 object(s) keep their place from the lower left corner"),
        "{}",
        last(&a)
    );
    let d = &mut a.history.authority.as_mut().unwrap().doc;
    d.save_3dm_copy(&out).unwrap();
    let table = hd::testing::view_table(&out).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let line = "page 0 'Sheet A' 594 x 420 mm shown 594 x 420 printer 'Plotter'";
    assert!(table.contains(&line.into()), "{table:?}");
}

/// The command line, the help line and an enabled row of the Drafting menu reach it.
#[test]
fn the_command_line_help_and_a_menu_reach_it() {
    use narwhal_host_chrome::content::MenuRow;
    let mut a = app();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let (_, drafting) = menus.iter().find(|(n, _)| *n == "Drafting").unwrap();
    let row = drafting.iter().any(|r| {
        matches!(r, MenuRow::Item { label, command: Some(c), enabled: true }
            if label == "Layout Properties" && c == "layoutproperties")
    });
    let reached = (
        crate::app::HOST_RUN_COMMANDS.contains(&NAME),
        crate::app::HOST_DISPATCH_KEYS.contains(&"layoutproperties"),
        crate::help_lines::HELP.iter().any(|(k, _)| *k == NAME),
        row,
    );
    assert_eq!(reached, (true, true, true, true));
}
