// SPDX-License-Identifier: GPL-3.0-or-later
//! The Monochrome display mode (#65). Shaded draws an object without a colour of its own
//! (black, the default layer's) in one light grey, with its edges and curves in the theme's
//! wire colour. So a Monochrome picture of coloured objects must be the Shaded
//! picture of the same objects without their colours.
use super::*;
use narwhal_ui_core::theme::ThemeId;

const WHOLE: [usize; 4] = [0, 0, SIZE as usize, SIZE as usize];

/// Every object black; its transparency and the selection stay.
fn without_colours(a: &mut App) {
    let selected = a.scene.selected.clone();
    for o in &mut a.scene.doc.objects {
        o.color = [0, 0, 0, o.color[3]];
    }
    a.scene.rebuild();
    a.scene.selected = selected;
}

/// The two groups of boxes, spheres and lines, the lines in strong colours: one of them the
/// closest a colour can come to the selection's.
fn coloured() -> App {
    let (mut a, _) = groups();
    a.scene.doc.objects[4].color = [255, 217, 0, 255];
    a.scene.doc.objects[9].color = [200, 0, 200, 255];
    a.scene.rebuild();
    a
}

fn in_theme(theme: ThemeId, test: impl FnOnce()) {
    crate::ui::TEST_THEME.with(|c| c.set(Some(theme)));
    test();
    crate::ui::TEST_THEME.with(|c| c.set(None));
}

/// Faces (see-through ones too), edges and curves lose their colours and nothing else, in
/// both themes: nothing selected, selected, moved by a Gumball drag, and flat shaded.
#[test]
fn monochrome_is_shaded_without_the_colours() {
    let mut shots = Shots::new();
    let shift = [
        1.0, 0.0, 0.0, 0.4, 0.0, 1.0, 0.0, 0.2, 0.0, 0.0, 1.0, 0.3, 0.0, 0.0, 0.0, 1.0,
    ];
    for theme in [ThemeId::Light, ThemeId::Dark] {
        in_theme(theme, || {
            for state in ["", "selected", "moving", "flat"] {
                let mut a = coloured();
                if state == "selected" || state == "moving" {
                    a.scene.selected = vec![1, 3, 6, 9];
                }
                let then = |r: &mut Renderer, _: &Gpu| {
                    r.set_moving((state == "moving").then_some(shift));
                    r.flat_shade.set(state == "flat");
                };
                let what = format!("{theme:?} {state}");
                let mono = shots.take(&a.scene, Mode::Monochrome, then);
                let coloured = shots.take(&a.scene, Mode::Shaded, then);
                without_colours(&mut a);
                let plain = shots.take(&a.scene, Mode::Shaded, then);
                assert!(differ(&mono, &coloured, WHOLE) > 5000, "{what}: fixture");
                assert_eq!(differ(&mono, &plain, WHOLE), 0, "{what}");
            }
        });
    }
}

/// The text drawn again on a text mask has the theme's wire colour too, or the selection's;
/// the mask keeps its own. GradientView's background shows as in a Shaded view.
#[test]
fn masked_texts_and_the_gradient_are_as_in_shaded() {
    let mut shots = Shots::new();
    for theme in [ThemeId::Light, ThemeId::Dark] {
        in_theme(theme, || {
            for (selected, gradient) in [(false, false), (true, false), (false, true)] {
                let mut a = app();
                typed(&mut a, "Text\nHeight=3\n2,4,0\nAB\n");
                a.scene.selected = vec![0];
                typed(&mut a, "TextMask Solid Color=200,10,30 Margin=1\n");
                a.scene.doc.objects[0].color = [0, 160, 60, 255];
                a.scene.rebuild();
                a.scene.selected = if selected { vec![0] } else { Vec::new() };
                let background = crate::render::Gradient {
                    on: gradient,
                    ..Default::default()
                };
                let then = |r: &mut Renderer, _: &Gpu| r.gradient.set(background.colors());
                let what = format!("{theme:?} selected {selected} gradient {gradient}");
                let mono = shots.take(&a.scene, Mode::Monochrome, then);
                let coloured = shots.take(&a.scene, Mode::Shaded, then);
                without_colours(&mut a);
                let plain = shots.take(&a.scene, Mode::Shaded, then);
                let bare = shots.take(&a.scene, Mode::Shaded, |r, _| r.gradient.set(None));
                assert_eq!(differ(&mono, &plain, WHOLE), 0, "{what}");
                // Shaded draws the text of a coloured object black in both themes.
                let other = theme == ThemeId::Dark && !selected;
                assert_eq!(differ(&mono, &coloured, WHOLE) > 100, other, "{what}");
                assert_eq!(differ(&plain, &bare, WHOLE) > 5000, gradient, "{what}");
            }
            shots.renderer.gradient.set(None);
        });
    }
}

/// The look itself: the red and the blue box' tops are the same neutral grey, and their
/// edges are dark.
#[test]
fn every_face_is_the_same_neutral_grey() {
    in_theme(ThemeId::Light, || {
        let a = coloured();
        let mut shots = Shots::new();
        let px = shots.take(&a.scene, Mode::Monochrome, |_, _| {});
        let at = |p| {
            let (x, y) = snap::project(&shots.cam, p).unwrap();
            pixel(&px, x as usize, y as usize)
        };
        let (red, blue) = (at([1.0, 1.0, 2.0]), at([0.0, 4.0, 3.0]));
        for c in [red, blue] {
            let (low, high) = (c.iter().min().unwrap(), c.iter().max().unwrap());
            assert!(high - low <= 3, "neutral: {c:?}");
            assert!(*low > 100, "light: {c:?}");
        }
        assert!((0..3).all(|k| red[k].abs_diff(blue[k]) <= 12));
        // Along the red box' front top edge.
        let edge = at([1.0, 0.0, 2.0]);
        assert!(edge.iter().all(|&v| v < 120), "a dark edge: {edge:?}");
    });
}

/// An analysis keeps its false colours: they are what it shows.
#[test]
fn an_analysis_keeps_its_colours() {
    if !cfg!(feature = "exact") {
        return;
    }
    in_theme(ThemeId::Light, || {
        let mut a = coloured();
        a.scene.selected = vec![0];
        typed(&mut a, "DraftAngleAnalysis\n");
        a.scene.selected.clear();
        let mut shots = Shots::new();
        let mono = shots.take(&a.scene, Mode::Monochrome, |_, _| {});
        let greens = (0..SIZE as usize)
            .flat_map(|y| (0..SIZE as usize).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let [r, g, b] = pixel(&mono, x, y).map(i32::from);
                (r - g).abs().max((g - b).abs()) > 60
            })
            .count();
        assert!(greens > 500, "false colours show: {greens}");
        without_colours(&mut a);
        let plain = shots.take(&a.scene, Mode::Shaded, |_, _| {});
        assert_eq!(differ(&mono, &plain, WHOLE), 0);
    });
}

/// A drag's own copy of the moved objects (not the renderer's) is grey as well, moved by a
/// matrix or built in place.
#[test]
fn a_drags_preview_is_grey_too() {
    let mut shots = Shots::new();
    let up = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.5, 0.0, 0.0, 0.0, 1.0,
    ];
    for matrix in [None, Some(up)] {
        let mut a = coloured();
        let mut take = |a: &App, mode| {
            let (faces, colors) = (a.scene.shaded.clone(), a.scene.colors(mode, false));
            shots.take(&a.scene, mode, |r, dev| {
                r.set_preview(dev, &faces, Some(&colors));
                r.set_preview_matrix(matrix);
            })
        };
        let mono = take(&a, Mode::Monochrome);
        without_colours(&mut a);
        let plain = take(&a, Mode::Shaded);
        assert_eq!(differ(&mono, &plain, WHOLE), 0, "{matrix:?}");
    }
    // In a Monochrome view the renderer can do the move itself, as in a Shaded one.
    let mut a = coloured();
    a.scene.selected = vec![0];
    for v in &mut a.scene.views {
        v.mode = Mode::Monochrome;
    }
    assert!(a.scene.renderer_can_move());
}

/// The command sets it in one view or in all, without an Undo step; a saved layout brings it
/// back; and every display mode's toolbar button sets its mode, in the active view or, right
/// clicked, in all (an unbuilt one is refused by name).
#[test]
fn the_command_and_the_toolbar_buttons_set_it() {
    let mut a = crate::app::tests::four_views();
    typed(&mut a, "Box\n0,0,0\n2,2,0\n2\n");
    let undos = steps(&a);
    let modes = |a: &App| -> Vec<Mode> { a.scene.views.iter().map(|v| v.mode).collect() };
    use Mode::{Monochrome as M, Shaded as S};
    a.scene.active = 1;
    a.set_mode(S);
    typed(&mut a, "SetDisplayMode Shaded Viewport=All\n");
    typed(&mut a, "SetDisplayMode Monochrome\n");
    assert_eq!(modes(&a), [S, M, S, S], "{:?}", a.hud.cmd.transcript());
    let saved = a.scene.layout_json();
    typed(&mut a, "SetDisplayMode Shaded\n");
    a.scene.restore_layout(&saved).unwrap();
    assert_eq!(modes(&a), [S, M, S, S]);
    typed(&mut a, "SetDisplayMode Shaded Viewport=All\n");

    a.enable_chrome().unwrap();
    let bars = narwhal_host_chrome::content::toolbars().unwrap();
    let buttons = (bars.tabs.iter().map(|(_, b)| b))
        .chain(bars.flyouts.values())
        .flatten()
        .filter(|b| b.command.as_deref() == Some("setdisplaymode"));
    let mut set = std::collections::BTreeSet::new();
    for button in buttons {
        for right in [false, true] {
            let (lines, rest) = narwhal_host_chrome::content::activation(button, right);
            let Some(name) = lines.iter().find_map(|l| l.strip_prefix("Mode=")) else {
                continue;
            };
            let chrome = a.hud.chrome.as_ref().unwrap();
            assert!(chrome.button_enabled(button, right), "{lines:?}");
            a.run_toolbar(
                "SetDisplayMode",
                &["Shaded".into(), "Viewport=All".into()],
                false,
            );
            a.run_toolbar(&lines[0], &lines[1..], rest);
            let what = format!("{lines:?}: {}", said(&a));
            let Ok(mode) = crate::render::parse_mode(name) else {
                assert!(said(&a).contains("not implemented yet"), "{what}");
                assert_eq!(modes(&a), [S; 4], "{what}");
                continue;
            };
            let want = if lines.contains(&"Viewport=All".to_string()) {
                [mode; 4]
            } else {
                [S, mode, S, S]
            };
            assert_eq!(modes(&a), want, "{what}");
            set.insert((mode.name(), want[0] == mode));
        }
    }
    assert!(set.contains(&("Monochrome", false)), "{set:?}");
    assert!(set.contains(&("Monochrome", true)), "{set:?}");
    assert!(set.contains(&("Ghosted", false)), "{set:?}");
    assert_eq!(steps(&a), undos, "no Undo step");
}

/// The .3dm file keeps it, under openNURBS' own id for Monochrome, and an object's own
/// Monochrome too.
#[test]
fn a_3dm_file_keeps_it() {
    let (mut a, ids) = boxes(2);
    run(&mut a, &ids[..1], "SetObjectDisplayMode Monochrome");
    a.scene.active = 0;
    a.set_mode(Mode::Monochrome);
    let path = std::env::temp_dir().join(format!("nw-monochrome-{}.3dm", std::process::id()));
    typed(&mut a, &format!("SaveAs {}\n", path.display()));
    let file = hd::Document::open_3dm(&path).unwrap();
    // opennurbs_statics.cpp, ON_StandardDisplayModeId::Monochrome.
    let id = hd::Id::parse_uuid("e1b5c8a2-ed43-4872-9a01-814e612d5363").unwrap();
    assert_eq!(file.viewport_views()[0].display_mode, id);
    assert!(stored(&file, ids[0]).iter().all(|(_, mode)| *mode == id));
    assert!(!stored(&file, ids[0]).is_empty());
    let mut b = app();
    typed(&mut b, &format!("Open {}\n", path.display()));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(b.scene.views[0].mode, Mode::Monochrome);
    assert!(drawn(&b, ids[0]).contains(&Some(Mode::Monochrome)));
}
