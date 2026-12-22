//! The Library panel matches today's Blender-hosted panel (narwhal3d/library_panel.py
//! over ui_core `library_panel::plan_draw` and the library engine's `layout`):
//! geometry, title-row buttons, card colours, titled menus, forms, wheel step.
//! Each test goes red if its parity fix is reverted.

use narwhal_host_chrome::panels::library::{
    store_layout, FormMode, LibMenu, LibraryAsset, LibraryPanel,
};
use narwhal_host_chrome::*;
use narwhal_ui_core::draw_list::DrawList;
use narwhal_ui_paint_wgpu::{decode_v4, PaintOp};
use std::collections::BTreeSet;

const W: u32 = 1500;
const H: u32 = 950;

fn measure(text: &str, px: f64) -> f64 {
    text.chars().count() as f64 * px * 0.5
}

fn chrome() -> Chrome {
    let reg: BTreeSet<String> = ["new", "open", "line"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    Chrome::new(&reg).unwrap()
}

fn state(n: usize) -> ChromeState {
    ChromeState {
        dock_tab: DockTab::Library,
        library: LibraryPanel {
            categories: vec![
                ("uncategorized".into(), "Uncategorized".into()),
                ("c1".into(), "Workshop".into()),
            ],
            assets: (0..n)
                .map(|i| LibraryAsset {
                    id: format!("a{i}"),
                    name: format!("Part {i}"),
                    category_id: "c1".into(),
                    source_file: format!("/lib/a{i}.3dm"),
                    thumbnail: format!("/lib/a{i}.png"),
                    image: Some(4000 + i as u32),
                })
                .collect(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn lay(c: &mut Chrome, s: &ChromeState) -> Vec<PaintOp> {
    let mut l = DrawList::new(W, H, 1).unwrap();
    c.layout(W, H, s, &mut measure, &mut l).unwrap();
    decode_v4(&l.finish().unwrap()).unwrap().ops
}

fn off(r: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [r[0] + b[0], r[1] + b[1], r[2] + b[0], r[3] + b[1]]
}

fn close(a: [f64; 4], b: [f64; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
}

fn rect(c: &Chrome, t: Target) -> [f64; 4] {
    c.frame()
        .rect_of(&t)
        .unwrap_or_else(|| panic!("{t:?} drawn"))
}

fn texts(ops: &[PaintOp]) -> Vec<String> {
    ops.iter()
        .filter_map(|o| match o {
            PaintOp::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn tris_of(ops: &[PaintOp], rgb: [u8; 3]) -> usize {
    ops.iter()
        .filter(|o| match o {
            PaintOp::Tris { color, .. } => {
                (0..3).all(|k| (color[k] * 255.0 - rgb[k] as f32).abs() < 0.6)
            }
            _ => false,
        })
        .count()
}

fn click(c: &mut Chrome, r: [f64; 4], button: PointerButton) -> Vec<Action> {
    let (x, y) = ((r[0] + r[2]) / 2.0, H as f64 - (r[1] + r[3]) / 2.0);
    c.event(Input::PointerDown { x, y, button })
}

/// MEASURED: `narwhal-library-core` answered these for
/// {"op":"layout","width":163,"height":727,"scale":0.8,...}.
#[test]
fn store_layout_matches_the_library_engine() {
    let l = store_layout(163.0, 727.0, 0.8, 50.0, 7);
    assert!(close(l.search, [7.2, 695.0, 155.8, 719.8]));
    assert!(close(l.category, [7.2, 665.4, 128.6, 688.6]));
    assert!(close(l.category_add, [132.6, 665.4, 155.8, 688.6]));
    assert!(close(l.overview, [7.2, 643.8, 155.8, 660.6]));
    assert!(close(l.grid, [7.2, 30.4, 155.8, 639.0]));
    assert!(close(l.footer, [7.2, 0.0, 155.8, 24.0]));
    assert_eq!((l.scroll, l.max_scroll), (0.0, 0.0), "fits: no scroll");
    assert_eq!(l.tiles.len(), 7);
    let (i, b, a, n, m) = l.tiles[0];
    assert_eq!(i, 0);
    assert!(close(b, [7.2, 542.3, 78.3, 637.4]));
    assert!(close(a, [7.2, 566.3, 78.3, 637.4]));
    assert!(close(n, [11.2, 542.3, 59.9, 566.3]));
    assert!(close(m, [59.9, 542.3, 78.3, 566.3]));
    assert!(close(l.tiles[6].1, [7.2, 237.8, 78.3, 332.9]));
    assert!(close(l.back, [7.2, 697.4, 27.2, 717.4]));
    assert!(close(l.title, [32.0, 695.0, 155.8, 719.8]));
    assert!(close(l.head, [0.0, 688.6, 163.0, 727.0]));
    assert!(close(l.cancel, [7.2, 8.0, 78.3, 35.2]));
    assert!(close(l.submit, [84.7, 8.0, 155.8, 35.2]));
    let l = store_layout(163.0, 727.0, 0.8, 50.0, 40);
    assert_eq!((l.scroll, l.max_scroll), (50.0, 1423.0));
    assert_eq!(l.tiles.len(), 14);
    assert!(close(l.tiles[0].1, [7.2, 592.3, 78.3, 687.4]));
    assert!(close(l.tiles[13].1, [84.7, -16.7, 155.8, 78.4]));
    let l = store_layout(150.0, 400.0, 1.0, 0.0, 3);
    assert_eq!(l.tiles.len(), 2, "one column under 180 px");
    assert!(close(l.tiles[0].1, [9.0, 126.0, 141.0, 288.0]));
}

/// Search, category, its "+", the tiles and their "..." sit where today's plan puts them.
#[test]
fn browse_controls_follow_the_engine_layout() {
    let mut c = chrome();
    let s = state(3);
    let ops = lay(&mut c, &s);
    let b = c.panel_body().expect("panel drawn");
    let l = store_layout(b[2] - b[0], b[3] - b[1], s.scale, 0.0, 3);
    assert!(close(rect(&c, Target::LibrarySearch), off(l.search, b)));
    assert!(close(rect(&c, Target::LibraryCategory), off(l.category, b)));
    assert!(close(
        rect(&c, Target::LibraryFormNewCategory),
        off(l.category_add, b)
    ));
    for (i, card, _, _, more) in &l.tiles {
        let id = format!("a{i}");
        assert!(close(
            rect(&c, Target::LibraryAsset(id.clone())),
            off(*card, b)
        ));
        assert!(close(rect(&c, Target::LibraryAssetMore(id)), off(*more, b)));
    }
    let t = texts(&ops);
    for want in [
        "Search your library\u{2026}",
        "All assets",
        "Your assets \u{b7} 3",
        "Part 0",
        narwhal_host_chrome::panels::library::DEFAULT_NOTICE,
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    // The bundled font has neither glyph: they are drawn, never sent as text (tofu).
    assert!(
        !t.iter()
            .any(|x| x.contains('\u{22ef}') || x.contains('\u{25be}')),
        "{t:?}"
    );
    // The "..." opens the asset menu; the "+" opens New category.
    let more = rect(&c, Target::LibraryAssetMore("a1".into()));
    assert_eq!(
        click(&mut c, more, PointerButton::Left),
        [
            Action::LibraryMenu(LibMenu::Asset("a1".into())),
            Action::Redraw
        ]
    );
    let plus = rect(&c, Target::LibraryFormNewCategory);
    assert_eq!(
        click(&mut c, plus, PointerButton::Left)[0],
        Action::LibraryForm(narwhal_host_chrome::panels::library::FormControl::NewCategory)
    );
}

/// "+" and "..." live on the title row (27 px chips, 3 px apart), not in the body.
#[test]
fn add_and_manage_are_title_row_chips() {
    let mut c = chrome();
    let s = state(0);
    let ops = lay(&mut c, &s);
    let b = c.panel_body().unwrap();
    let add = rect(&c, Target::LibraryAdd);
    let manage = rect(&c, Target::LibraryManage);
    assert!(
        add[1] >= b[3] && manage[1] >= b[3],
        "{add:?} above body {b:?}"
    );
    assert!((add[2] - add[0] - 27.0).abs() < 1e-6);
    assert!((manage[0] - add[2] - 3.0).abs() < 1e-6);
    assert!((add[3] - add[1] - (m_title() - 8.0)).abs() < 1e-6);
    // "+" is the active chip: ACCENT_SOFT fill.
    assert!(tris_of(&ops, [0xD9, 0xE7, 0xFF]) >= 1);
    assert!(texts(&ops).contains(&"No assets found".to_string()));
}

fn m_title() -> f64 {
    narwhal_host_chrome::metrics::PANEL_TITLE_H
}

/// Cards and art wells use today's colours; the hovered card lifts and shows the
/// insert hint.
#[test]
fn tiles_paint_todays_cards() {
    let mut c = chrome();
    let s = state(2);
    let ops = lay(&mut c, &s);
    assert_eq!(tris_of(&ops, [251, 253, 255]), 2, "card fill");
    assert_eq!(tris_of(&ops, [237, 242, 248]), 2, "art well");
    assert_eq!(tris_of(&ops, [213, 222, 234]), 2, "card border");
    let card = rect(&c, Target::LibraryAsset("a0".into()));
    let mut s = s;
    s.library.hover_frames = vec![("a0".into(), 9)];
    let ops = lay(&mut c, &s);
    assert!(
        texts(&ops).iter().any(|t| t.starts_with("Click or")),
        "insert hint"
    );
    // The hovered card's fill rises 1 px (scale 1); its hit box stays put (plan_draw).
    let top = |ops: &[PaintOp]| {
        ops.iter()
            .filter_map(|o| match o {
                PaintOp::Tris { xy, color } if (color[0] * 255.0 - 251.0).abs() < 0.6 => Some(
                    xy.iter()
                        .skip(1)
                        .step_by(2)
                        .fold(f32::MIN, |a, &b| a.max(b)),
                ),
                _ => None,
            })
            .collect::<Vec<f32>>()
    };
    let lifted = top(&ops);
    let flat = top(&lay(&mut chrome(), &state(2)));
    assert!(
        (lifted[0] - flat[0] - 1.0).abs() < 1e-3,
        "lift {lifted:?} {flat:?}"
    );
    assert_eq!(lifted[1], flat[1], "only the hovered card lifts");
    assert!(close(rect(&c, Target::LibraryAsset("a0".into())), card));
}

/// Menus are today's titled popups hanging from the pressed control.
#[test]
fn menus_are_titled_popups() {
    let mut c = chrome();
    let mut s = state(2);
    lay(&mut c, &s);
    let add = rect(&c, Target::LibraryAdd);
    s.library.menu = Some(LibMenu::Add);
    s.dropdown_open = true;
    let ops = lay(&mut c, &s);
    let t = texts(&ops);
    for want in [
        "Add to Library",
        "Add selected object\u{2026}",
        "Import asset file\u{2026}",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    // Today's two rows first; "Add current file" is the native addition after them.
    let rows: Vec<&String> = t
        .iter()
        .skip_while(|x| *x != "Add to Library")
        .skip(1)
        .take(3)
        .collect();
    assert_eq!(
        rows,
        [
            "Add selected object\u{2026}",
            "Import asset file\u{2026}",
            "Add current file"
        ]
    );
    let row = rect(&c, Target::DropdownItem(0));
    // Top 3 px under the button, 4 px inset, 22 px title, rows 22 px.
    assert!(
        (row[3] - (add[1] - 3.0 - 4.0 - 22.0)).abs() < 1e-6,
        "{row:?} {add:?}"
    );
    assert!((row[3] - row[1] - 22.0).abs() < 1e-6);
    // Category list: "All assets" first under a "Category" title.
    s.library.menu = None;
    let t = texts(&lay(&mut c, &s));
    assert!(t.contains(&"Category".to_string()), "{t:?}");
    assert!(t.contains(&"All assets".to_string()));
    // Remove draws in today's danger red.
    s.library.menu = Some(LibMenu::Asset("a0".into()));
    let ops = lay(&mut c, &s);
    let red = ops.iter().any(|o| {
        matches!(o, PaintOp::Text { text, color, .. }
        if text == "Remove from Library\u{2026}"
            && (color[0] * 255.0 - 208.0).abs() < 0.6 && (color[1] * 255.0 - 77.0).abs() < 0.6)
    });
    assert!(red, "danger row ink");
}

/// The capture form: back chip and title in the head, fields, footer Cancel and a
/// primary (accent-filled) submit at the engine's editor rects.
#[test]
fn forms_follow_the_editor_layout() {
    let mut c = chrome();
    let mut s = state(1);
    s.library.open_form(FormMode::Capture, None, None);
    let ops = lay(&mut c, &s);
    let b = c.panel_body().unwrap();
    let l = store_layout(b[2] - b[0], b[3] - b[1], s.scale, 0.0, 1);
    assert!(
        close(rect(&c, Target::LibraryFormCancel), off(l.back, b)),
        "back chip"
    );
    assert!(close(rect(&c, Target::LibraryFormSubmit), off(l.submit, b)));
    let t = texts(&ops);
    for want in [
        "Add selected object",
        "Asset name",
        "Save in category",
        "New category\u{2026}",
        "Cancel",
        "Save to library",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    assert!(
        tris_of(&ops, [0x26, 0x6C, 0xE2]) >= 1,
        "primary submit is accent"
    );
}

/// The hover fade: frames climb to 9 on the hovered tile and fall back to nothing,
/// with today's eased weight (library_core `hover_frames`).
#[test]
fn hover_fades_in_and_out() {
    use narwhal_host_chrome::panels::library::hover_frame;
    let mut p = state(2).library;
    assert!(
        p.hover_animating(Some("a0")),
        "a newly hovered tile starts its fade"
    );
    let mut steps = 0;
    while p.hover_step(Some("a0")) {
        steps += 1;
    }
    assert_eq!(steps, 9, "nine 1/60 s frames in");
    assert_eq!(p.hover_frames, vec![("a0".to_string(), 9)]);
    assert!(!p.hover_animating(Some("a0")));
    assert!(p.hover_animating(None));
    p.hover_step(Some("a1"));
    assert_eq!(
        p.hover_frames,
        vec![("a0".to_string(), 8), ("a1".to_string(), 1)]
    );
    for _ in 0..9 {
        p.hover_step(Some("a1"));
    }
    assert_eq!(p.hover_frames, vec![("a1".to_string(), 9)], "a0 faded out");
    assert_eq!(hover_frame(0, 1.0), (0.0, 0.0, 4.0));
    assert_eq!(hover_frame(9, 2.0), (1.0, 2.0, 0.0));
    let (w4, _, _) = hover_frame(4, 1.0);
    assert!(w4 > 0.4 && w4 < 0.9, "eased midway weight {w4}");
}

/// The wheel scrolls the grid by today's 65 px step, clamped to the content.
#[test]
fn wheel_scrolls_by_todays_step() {
    let mut c = chrome();
    let mut s = state(40);
    lay(&mut c, &s);
    let card = rect(&c, Target::LibraryAsset("a0".into()));
    let (x, y) = (
        (card[0] + card[2]) / 2.0,
        H as f64 - (card[1] + card[3]) / 2.0,
    );
    assert!(c.wheel(x, y, -1.0, &mut s));
    assert!(
        (s.library_scroll - 65.0).abs() < 1e-9,
        "{}",
        s.library_scroll
    );
    for _ in 0..200 {
        c.wheel(x, y, -1.0, &mut s);
        lay(&mut c, &s);
    }
    assert!(c
        .frame()
        .rect_of(&Target::LibraryAsset("a39".into()))
        .is_some());
    c.wheel(x, y, 3.0, &mut s);
    let b = c.panel_body().unwrap();
    let max = store_layout(b[2] - b[0], b[3] - b[1], s.scale, 1e9, 40).max_scroll;
    assert!((s.library_scroll - (max - 195.0)).abs() < 1e-9);
}
