// SPDX-License-Identifier: GPL-3.0-or-later
//! TextMask (#1839).
use super::super::tests::{app, last, typed};
use super::*;
use crate::document::Geometry;
use narwhal_host_document::Document;

const BACKGROUND: TextMask = TextMask {
    on: true,
    color: None,
    margin: 0.0,
};

fn doc(a: &App) -> &Document {
    &a.history.authority.as_ref().unwrap().doc
}
fn undos(a: &App) -> usize {
    doc(a).undo_count()
}
fn masks(a: &App) -> Vec<TextMask> {
    let info = |id: Id| doc(a).annotation_info(id).ok();
    let ids = doc(a).object_ids().to_vec();
    ids.into_iter().filter_map(info).map(|i| i.mask).collect()
}
/// A text and an aligned dimension, both selected.
fn two() -> App {
    let mut a = app();
    typed(&mut a, "Text\n2,3,0\nHello\n");
    typed(&mut a, "DimAligned\n0,0,0\n4,0,0\n0,2,0\n");
    typed(&mut a, "SelAll\n");
    a
}
/// The rectangle drawn behind the text of the object at `k`.
fn drawn(a: &App, k: usize) -> Option<Box<crate::document::TextMask>> {
    match &a.scene.doc.objects[k].geometry {
        Geometry::Annotation { mask, .. } => mask.clone(),
        g => panic!("{g:?}"),
    }
}
fn near(p: [f64; 3], q: [f64; 3]) -> bool {
    (0..3).all(|i| (p[i] - q[i]).abs() < 1e-9)
}

/// The acceptance test: a text and a dimension with a background mask and a margin keep
/// both through each file format, as one Undo step.
#[test]
fn a_background_mask_and_its_margin_are_saved_and_reopened() {
    let mut a = two();
    let n = undos(&a);
    typed(&mut a, "TextMask Mask=Background Margin=0.5\n");
    let want = TextMask {
        margin: 0.5,
        ..BACKGROUND
    };
    assert_eq!(masks(&a), [want; 2], "{}", last(&a));
    assert_eq!(last(&a), "TextMask: background mask behind 2 text(s)");
    assert_eq!(undos(&a), n + 1, "one Undo step");
    assert_eq!(a.scene.selected, [0, 1], "still selected");

    let dir = std::env::temp_dir().join(format!("nw-text-mask-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["m.3dm", "m.narwhal"] {
        let path = dir.join(name);
        let d = &mut a.history.authority.as_mut().unwrap().doc;
        let back = if name.ends_with(".3dm") {
            d.save_3dm_copy(&path).unwrap();
            Document::open_3dm(&path).unwrap()
        } else {
            d.save_narwhal(&path).unwrap();
            Document::open_narwhal(&path).unwrap()
        };
        let ids = back.object_ids().to_vec();
        let read: Vec<_> = (ids.iter())
            .map(|id| back.annotation_info(*id).unwrap().mask)
            .collect();
        assert_eq!(read, [want; 2], "{name}");
        let shown = crate::authority::display_cache(&back).unwrap();
        for (now, was) in shown.objects.iter().zip(&a.scene.doc.objects) {
            assert_eq!(now.geometry, was.geometry, "{name}: drawn as before");
        }
    }
    std::fs::remove_dir_all(&dir).ok();

    typed(&mut a, "Undo\n");
    assert_eq!(masks(&a), [TextMask::default(); 2]);
    assert!(drawn(&a, 0).is_none());
    typed(&mut a, "Redo\n");
    assert_eq!(masks(&a), [want; 2]);
}

/// The acceptance test: with nothing selected nothing changes and nothing can be undone.
/// The command asks for a selection; Enter or Esc without one ends it.
#[test]
fn nothing_selected_changes_nothing() {
    let mut a = two();
    typed(&mut a, "SelNone\n");
    let (n, before) = (undos(&a), a.scene.doc.objects.clone());
    typed(&mut a, "TextMask\n");
    assert!(
        a.prompt().starts_with("Select text or dimensions to mask"),
        "{}",
        a.prompt()
    );
    typed(&mut a, "\n");
    typed(&mut a, "TextMask\n");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    typed(&mut a, "TextMask Mask=Background\n\n");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    assert!(a.prop_prompt.is_none());
    assert_eq!(undos(&a), n, "no Undo step");
    assert!(a.scene.doc.objects == before);
}

/// The acceptance test: on the command line, the help line and the menu.
#[test]
fn the_command_is_on_the_command_line_the_help_line_and_the_menu() {
    assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
    assert!(crate::app::HOST_DISPATCH_KEYS.contains(&"textmask"));
    assert!(crate::help_lines::help_line(NAME).is_some());
    assert!(crate::commands::refusal("textmask").is_none());
    // Its row on the Drafting menu is enabled, and the row's key starts it.
    use narwhal_host_chrome::content::MenuRow;
    let mut a = two();
    a.enable_chrome().unwrap();
    let menus = a.hud.chrome.as_ref().unwrap().menus();
    let (_, rows) = menus.iter().find(|(n, _)| n == "Drafting").unwrap();
    let row = |r: &&MenuRow| match r {
        MenuRow::Item {
            label,
            command,
            enabled,
            ..
        } => *enabled && label == "Text Mask" && command.as_deref() == Some("textmask"),
        _ => false,
    };
    assert_eq!(rows.iter().filter(row).count(), 1, "{rows:?}");
    a.run_chrome_command("textmask");
    assert_eq!(a.prop_prompt, Some(NAME));
}

/// Enter at the prompt toggles: a mask for all unless all have one, then none. A mask that
/// comes back has its margin and colour again.
#[test]
fn enter_toggles_the_masks() {
    let mut a = two();
    typed(&mut a, "TextMask\n");
    let asks = "Text mask ( None  Background  Solid  Color=255,255,255  Margin=0 ) <Background>:";
    assert_eq!(last(&a), asks);
    typed(&mut a, "\n");
    assert_eq!(masks(&a), [BACKGROUND; 2]);
    typed(&mut a, "TextMask Margin=0.25\n");
    assert!(last(&a).ends_with("Margin=0.25 ) <Background>:"));
    typed(&mut a, "\n");
    let wide = TextMask {
        margin: 0.25,
        ..BACKGROUND
    };
    assert_eq!(masks(&a), [wide; 2], "an option given is applied");

    // Only the text loses its mask, so the next toggle gives it one again.
    a.scene.selected = vec![0];
    typed(&mut a, "TextMask\n");
    assert!(last(&a).ends_with("<None>:"), "{}", last(&a));
    typed(&mut a, "\n");
    assert_eq!(last(&a), "TextMask: mask removed from 1 text(s)");
    assert_eq!(masks(&a), [TextMask { on: false, ..wide }, wide]);
    typed(&mut a, "SelAll\nTextMask\n\n");
    assert_eq!(last(&a), "TextMask: background mask behind 1 text(s)");
    assert_eq!(masks(&a), [wide; 2]);

    // Nothing left to change: no Undo step.
    let n = undos(&a);
    typed(&mut a, "TextMask Background\n");
    assert_eq!(last(&a), "TextMask: nothing to change");
    assert_eq!(undos(&a), n);
}

/// Solid has the colour given, the one the mask had, or white; the options can be given in
/// one line or answered one by one, and what is not given stays as each text has it.
#[test]
fn solid_colors_and_options() {
    let mut a = two();
    typed(&mut a, "TextMask\nColor\n");
    assert_eq!(last(&a), "Mask color (R,G,B or #RRGGBB) <255,255,255>:");
    typed(&mut a, "#C80A1E\n");
    assert!(last(&a).contains("Color=200,10,30"), "{}", last(&a));
    assert!(last(&a).ends_with("<Solid>:"), "a colour means Solid");
    typed(&mut a, "Margin\n");
    assert_eq!(last(&a), "Margin beyond the text <0>:");
    typed(&mut a, "2\n");
    assert!(last(&a).contains("Margin=2 "), "{}", last(&a));
    // Enter at a value keeps the one shown.
    typed(&mut a, "Margin\n\nColor\n\n");
    let kept = "Color=200,10,30  Margin=2 ) <Solid>:";
    assert!(last(&a).ends_with(kept), "{}", last(&a));
    assert!(!a.hud.cmd.transcript().iter().any(|l| l.contains("must be")));
    typed(&mut a, "\n");
    let red = TextMask {
        on: true,
        color: Some([200, 10, 30]),
        margin: 2.0,
    };
    assert_eq!(masks(&a), [red; 2]);
    assert_eq!(
        last(&a),
        "TextMask: mask in color 200,10,30 behind 2 text(s)"
    );

    // The dimension alone: another margin, the colour stays.
    a.scene.selected = vec![1];
    typed(&mut a, "TextMask Margin=1\n\n");
    let narrow = TextMask { margin: 1.0, ..red };
    assert_eq!(masks(&a), [red, narrow]);
    // Both to another colour: each keeps its margin.
    typed(&mut a, "SelAll\nTextMask Solid Color=1,2,3\n");
    let blue = |m: TextMask| TextMask {
        color: Some([1, 2, 3]),
        ..m
    };
    assert_eq!(masks(&a), [blue(red), blue(narrow)]);
    typed(&mut a, "TextMask Mask=Background\n");
    typed(&mut a, "TextMask Mask=Solid\n");
    let white = Some(WHITE);
    assert!(masks(&a).iter().all(|m| m.color == white), "white at first");
    // An option without a value beside the mask is asked for, then the command runs.
    typed(&mut a, "TextMask Solid Color\n");
    assert!(last(&a).starts_with("Mask color"), "{}", last(&a));
    typed(&mut a, "9 8 7\n");
    assert!(a.prop_prompt.is_none(), "{}", last(&a));
    assert!(masks(&a).iter().all(|m| m.color == Some([9, 8, 7])));
}

/// What is not understood or not supported is refused by name and changes nothing; at the
/// prompt it is asked again.
#[test]
fn bad_options_are_refused_by_name() {
    let mut a = two();
    let n = undos(&a);
    for (line, says) in [
        ("TextMask Mask=Glow", "unknown option \"Mask=Glow\""),
        ("TextMask Frame=Yes", "unknown option \"Frame=Yes\""),
        (
            "TextMask Mask=Solid Margin=-1",
            "Margin must be zero or more",
        ),
        (
            "TextMask Mask=Solid Margin=inf",
            "Margin must be zero or more",
        ),
        (
            "TextMask Mask=Solid Margin=wide",
            "Margin must be zero or more",
        ),
        ("TextMask Color=1,2,3,128", "not implemented yet"),
        ("TextMask Color=300,0,0", "TextMask: "),
    ] {
        typed(&mut a, &format!("{line}\n"));
        assert!(last(&a).contains(says), "{line}: {}", last(&a));
        assert!(a.prop_prompt.is_none(), "{line}");
    }
    typed(&mut a, "TextMask Margin=0.5\nGlow\n");
    assert_eq!(a.prop_prompt, Some(NAME));
    assert!(last(&a).contains("Margin=0.5 "), "{}", last(&a));
    typed(&mut a, "Margin\n-3\n");
    assert_eq!(last(&a), "Margin beyond the text <0.5>:", "asked again");
    a.key(narwhal_ui_core::routing::Key::Esc, 0, "");
    assert!(a.prop_prompt.is_none());
    assert_eq!(undos(&a), n);
    assert_eq!(masks(&a), [TextMask::default(); 2]);
}

/// Leaders have a mask as texts do; a hatch, a text dot and a curve are counted as skipped.
#[test]
fn what_has_no_text_to_mask_is_skipped_and_named() {
    let mut a = app();
    typed(&mut a, "Leader\n0,0,0\n3,3,0\n\nNote\n");
    typed(&mut a, "Circle\n9,0,0\n2\n");
    a.scene.selected = vec![1];
    typed(&mut a, "Hatch\n\n");
    let auth = a.history.authority.as_mut().unwrap();
    auth.step("Dot", |tx| tx.add_text_dot([5.0, 5.0, 0.0], "Mark"))
        .unwrap();
    a.after_layer_edit(Ok(String::new()));
    typed(&mut a, "SelAll\n");
    let count = a.scene.selected.len();
    assert_eq!(count, 4, "{:?}", a.scene.doc.objects);
    typed(&mut a, "TextMask Background\n");
    let says = "background mask behind 1 text(s); 3 object(s) without a text to mask skipped";
    assert_eq!(last(&a), format!("TextMask: {says}"));
    let on: Vec<bool> = masks(&a).iter().map(|m| m.on).collect();
    assert_eq!(on.iter().filter(|on| **on).count(), 1, "{on:?}");
    let n = undos(&a);
    a.scene.selected = vec![1];
    typed(&mut a, "TextMask Background\n");
    let says = "1 object(s) without a text to mask skipped";
    assert_eq!(last(&a), format!("TextMask: {says}"));
    assert_eq!(undos(&a), n);
}

/// The rectangle drawn is the text's box and the margin around it: "AB" of height 3 is
/// 4.5 wide on the stroke font's grid (two letters of 5, less 1, in sixths of the height).
/// It moves and turns with the text.
#[test]
fn the_mask_is_the_text_box_and_its_margin() {
    let mut a = app();
    typed(&mut a, "Text\nHeight=3\n10,20,0\nAB\n");
    typed(&mut a, "SelAll\nTextMask Background Margin=0.5\n");
    let m = drawn(&a, 0).unwrap();
    // The text hangs from its point: from y 17 to y 20.
    let by_hand = [[9.5, 16.5], [15.0, 16.5], [15.0, 20.5], [9.5, 20.5]];
    for (c, [x, y]) in m.corners.iter().zip(by_hand) {
        assert!(near(*c, [x, y, 0.0]), "{:?}", m.corners);
    }
    assert_eq!(m.color, None);
    let mut g = a.scene.doc.objects[0].geometry.clone();
    crate::geom::translate(&mut g, [1.0, 2.0, 3.0]).unwrap();
    // A quarter turn about the world Z axis: (x, y) to (-y, x).
    let mut turn = [0.0; 16];
    (turn[1], turn[4], turn[10], turn[15]) = (-1.0, 1.0, 1.0, 1.0);
    crate::geom::transform(&mut g, &turn).unwrap();
    let Geometry::Annotation { mask: Some(m), .. } = &g else {
        panic!("{g:?}")
    };
    for (c, [x, y]) in m.corners.iter().zip(by_hand) {
        assert!(near(*c, [-(y + 2.0), x + 1.0, 3.0]), "{:?}", m.corners);
    }
    let (lo, hi) = crate::geom::bounds(&a.scene.doc.objects[0].geometry).unwrap();
    assert!(near(lo, [9.5, 16.5, 0.0]) && near(hi, [15.0, 20.5, 0.0]));
}

/// A dimension's mask is centred on its text, along the dimension; its measurement and
/// text height are as before.
#[test]
fn a_dimension_s_mask_is_centred_on_its_text() {
    let mut a = two();
    let id = doc(&a).object_ids()[1];
    let before = doc(&a).annotation_info(id).unwrap();
    typed(&mut a, "TextMask Solid Margin=0.25\n");
    let mut after = doc(&a).annotation_info(id).unwrap();
    let m = drawn(&a, 1).unwrap();
    let middle = [0, 1, 2].map(|i| (m.corners[0][i] + m.corners[2][i]) / 2.0);
    assert!(near(middle, before.points[5]), "{middle:?}");
    let height = m.corners[3][1] - m.corners[0][1];
    assert!((height - before.text_height - 0.5).abs() < 1e-9, "{height}");
    assert_eq!(m.color, Some(WHITE));
    after.mask = before.mask;
    assert_eq!(after, before, "nothing else changed");
}

/// A text with a mask keeps it when its height is scaled, and the mask grows with the text;
/// a text scaled first takes a mask and keeps its height. Text made into curves (TextObject)
/// is no text to mask.
#[test]
fn a_mask_and_a_scaled_text_height_keep_each_other() {
    let size = |a: &App| {
        let c = drawn(a, 0).unwrap().corners;
        (c[1][0] - c[0][0], c[2][1] - c[1][1])
    };
    let close = |p: (f64, f64), q: (f64, f64)| (p.0 - q.0).abs() < 1e-9 && (p.1 - q.1).abs() < 1e-9;
    for lines in [
        ["TextMask Background Margin=0.5\n", "ScaleTextHeight\n2\n"],
        ["ScaleTextHeight\n2\n", "TextMask Background Margin=0.5\n"],
    ] {
        let mut a = app();
        typed(&mut a, "Text\nHeight=3\n10,20,0\nAB\nSelAll\n");
        for line in lines {
            a.scene.selected = vec![0];
            typed(&mut a, line);
        }
        let id = doc(&a).object_ids()[0];
        let info = doc(&a).annotation_info(id).unwrap();
        let want = TextMask {
            margin: 0.5,
            ..BACKGROUND
        };
        // ScaleTextHeight scales the model space scale; the text height stays.
        assert_eq!(
            (info.text_height, info.model_scale, info.mask),
            (3.0, 2.0, want),
            "{}",
            last(&a)
        );
        // "AB" is 4.5 by 3 at height 3.
        assert!(close(size(&a), (10.0, 7.0)), "{:?}", size(&a));
    }
    let mut a = app();
    typed(&mut a, "TextObject\nAb\nHeight=2\n0,0,0\n");
    typed(&mut a, "SelAll\n");
    let n = a.scene.selected.len();
    assert!(n > 0, "{}", last(&a));
    typed(&mut a, "TextMask Background\n");
    let says = format!("TextMask: {n} object(s) without a text to mask skipped");
    assert_eq!(last(&a), says);
}
