//! Offscreen pixel tests: the chrome painted by the real wgpu painter, real fonts and
//! the packaged icons, read back and sampled. No window. Set `NW_CHROME_PNG=<dir>` to
//! keep the renders.

use narwhal_host_chrome::*;
use narwhal_ui_core::theme::{token_rgb, ThemeId};
use narwhal_ui_paint_wgpu::{FontSet, OffscreenGpu, RgbaImage};
use std::collections::BTreeSet;
use std::path::PathBuf;

const W: u32 = 1280;
const H: u32 = 800;

fn icons_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../narwhal3d/icons")
}

fn tok(name: &str) -> [u8; 3] {
    token_rgb(ThemeId::Light, name).unwrap()
}

/// Pixel at a list-coordinate point (y up).
fn at(img: &RgbaImage, x: f64, y: f64) -> [u8; 3] {
    let p = img.at(x as u32, H - 1 - y as u32);
    [p[0], p[1], p[2]]
}

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    (0..3).all(|k| a[k].abs_diff(b[k]) <= 2)
}

fn save(img: &RgbaImage, name: &str) {
    if let Some(dir) = std::env::var_os("NW_CHROME_PNG") {
        img.save_png(&PathBuf::from(dir).join(name)).unwrap();
    }
}

#[test]
fn chrome_pixels() {
    let gpu = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = gpu.painter(FontSet::bundled().unwrap());
    let registry: BTreeSet<String> = ["new", "open", "save"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut chrome = Chrome::new(&registry).unwrap();
    let loaded = chrome.register_icons(&mut painter, &gpu.device, &gpu.queue, &icons_dir());
    assert!(loaded > 300, "packaged icons loaded: {loaded}");
    let state = ChromeState {
        layers: vec![
            LayerRow {
                depth: 0,
                id: 1,
                name: "Default".into(),
                color: [0, 0, 0],
                visible: true,
                locked: false,
            },
            LayerRow {
                depth: 0,
                id: 2,
                name: "Red".into(),
                color: [220, 20, 20],
                visible: true,
                locked: false,
            },
        ],
        current_layer: Some(1),
        ..Default::default()
    };
    let render = |chrome: &mut Chrome, painter: &mut narwhal_ui_paint_wgpu::Painter| {
        let list = {
            let mut m = |t: &str, px: f64| painter.measure(0, px as f32, t).unwrap_or(0.0) as f64;
            chrome.paint_list(W, H, &state, &mut m).unwrap()
        };
        gpu.render(painter, &list, [1.0, 0.0, 1.0, 1.0]).unwrap().0
    };
    let img = render(&mut chrome, &mut painter);
    save(&img, "chrome.png");
    let f = chrome.frame().clone();
    // Bands carry their theme colours.
    assert!(close(at(&img, 1270.0, 790.0), tok("BAR_BG")), "menubar");
    assert!(
        close(at(&img, 1270.0, 750.0), tok("RIBBON_BG")),
        "category strip"
    );
    // Active category ("Standard") is the accent chip.
    let std_box = f.rect_of(&Target::Category("Standard".into())).unwrap();
    assert!(close(
        at(&img, std_box[0] + 2.0, std_box[1] + 8.0),
        tok("ACCENT_DEEP")
    ));
    // Its icon is drawn: the 26 px icon box is not a flat chip colour.
    let cx = (std_box[0] + std_box[2]) / 2.0;
    let iy = std_box[3] - 5.0 - 10.0 - 13.0;
    let differs = (-10..=10)
        .flat_map(|dx| (-10..=10).map(move |dy| (dx, dy)))
        .filter(|(dx, dy)| {
            !close(
                at(&img, cx + *dx as f64, iy + *dy as f64),
                tok("ACCENT_DEEP"),
            )
        })
        .count();
    assert!(differs > 20, "category icon ink: {differs}");
    // Current layer row is accent-soft; the red swatch shows the layer colour.
    let name = f.rect_of(&Target::LayerCell { id: 1, column: 0 }).unwrap();
    assert!(close(
        at(&img, name[2] - 4.0, name[1] + 3.0),
        tok("ACCENT_SOFT")
    ));
    let sw = f.rect_of(&Target::LayerCell { id: 2, column: 2 }).unwrap();
    assert!(close(
        at(&img, (sw[0] + sw[2]) / 2.0, (sw[1] + sw[3]) / 2.0),
        [220, 20, 20]
    ));
    // Menu closed: the area under File is the category strip.
    let file = f.rect_of(&Target::MenuTitle(0)).unwrap();
    // Between the label column and the shortcut column of the second row ("Open...").
    let probe = (file[0] + 120.0, file[1] - 30.0);
    assert!(!close(at(&img, probe.0, probe.1), tok("MENU_BG")));

    // MEASURED today (menu_hover 04): a hovered title with every menu closed is lit
    // like an open one.
    let edit = f.rect_of(&Target::MenuTitle(1)).unwrap();
    chrome.event(Input::PointerMove {
        x: (edit[0] + edit[2]) / 2.0,
        y: H as f64 - (edit[1] + edit[3]) / 2.0,
    });
    let img = render(&mut chrome, &mut painter);
    assert!(
        close(at(&img, edit[0] + 4.0, edit[1] + 6.0), tok("ACCENT_DEEP")),
        "hovered closed title"
    );

    // Open File: a white dropdown appears below the title; the title turns accent.
    let (x, y) = (
        (file[0] + file[2]) / 2.0,
        H as f64 - (file[1] + file[3]) / 2.0,
    );
    chrome.event(Input::PointerDown {
        x,
        y,
        button: PointerButton::Left,
    });
    let _ = render(&mut chrome, &mut painter);
    let row = chrome
        .frame()
        .rect_of(&Target::MenuRow(vec![0, 4]))
        .unwrap();
    let (hx, hy) = ((row[0] + row[2]) / 2.0, H as f64 - (row[1] + row[3]) / 2.0);
    chrome.event(Input::PointerMove { x: hx, y: hy });
    let img = render(&mut chrome, &mut painter);
    save(&img, "chrome_menu.png");
    assert!(
        close(at(&img, probe.0, probe.1), tok("MENU_BG")),
        "dropdown is open"
    );
    assert!(
        close(at(&img, file[0] + 4.0, file[1] + 6.0), tok("ACCENT_DEEP")),
        "open title"
    );
    // The hovered row ("Save", registered) is highlighted: MEASURED today, light grey.
    let hover = [211, 214, 217];
    assert!(
        close(at(&img, row[2] - 6.0, row[1] + 3.0), hover),
        "hovered Save"
    );
    // MEASURED today (menu_hover 02): an unbuilt row is only greyed, so it highlights
    // under the pointer like any other.
    let revert = chrome
        .frame()
        .rect_of(&Target::MenuRow(vec![0, 2]))
        .unwrap();
    let (rx, ry) = (
        (revert[0] + revert[2]) / 2.0,
        H as f64 - (revert[1] + revert[3]) / 2.0,
    );
    chrome.event(Input::PointerMove { x: rx, y: ry });
    let img2 = render(&mut chrome, &mut painter);
    assert!(
        close(at(&img2, revert[2] - 6.0, revert[1] + 3.0), hover),
        "unbuilt Revert"
    );

    // Escape closes it again.
    chrome.event(Input::Escape);
    let img = render(&mut chrome, &mut painter);
    assert!(!close(at(&img, probe.0, probe.1), tok("MENU_BG")));
}

/// MEASURED today in the dark theme (menu_hover, NARWHAL3D_THEME=dark): a hovered row is
/// rgb(88, 88, 88) with BAR_TEXT_STRONG text.
#[test]
fn dark_menu_hover_pixels() {
    let gpu = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = gpu.painter(FontSet::bundled().unwrap());
    let registry: BTreeSet<String> = ["new"].iter().map(|s| s.to_string()).collect();
    let mut chrome = Chrome::new(&registry).unwrap();
    let state = ChromeState {
        theme: ThemeId::Dark,
        ..Default::default()
    };
    let mut render = |chrome: &mut Chrome| {
        let list = {
            let mut m = |t: &str, px: f64| painter.measure(0, px as f32, t).unwrap_or(0.0) as f64;
            chrome.paint_list(W, H, &state, &mut m).unwrap()
        };
        gpu.render(&mut painter, &list, [1.0, 0.0, 1.0, 1.0])
            .unwrap()
            .0
    };
    let _ = render(&mut chrome);
    let file = chrome.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    chrome.event(Input::PointerDown {
        x: (file[0] + file[2]) / 2.0,
        y: H as f64 - (file[1] + file[3]) / 2.0,
        button: PointerButton::Left,
    });
    let _ = render(&mut chrome);
    let row = chrome
        .frame()
        .rect_of(&Target::MenuRow(vec![0, 0]))
        .unwrap();
    chrome.event(Input::PointerMove {
        x: (row[0] + row[2]) / 2.0,
        y: H as f64 - (row[1] + row[3]) / 2.0,
    });
    let img = render(&mut chrome);
    assert!(close(at(&img, row[2] - 6.0, row[1] + 3.0), [88, 88, 88]));
}

/// First x (from `from`) where a row of `img` changes colour, with the colours.
fn edges(img: &RgbaImage, y_down: u32, from: u32, to: u32) -> Vec<(u32, [u8; 3])> {
    let mut out = Vec::new();
    let mut prev: Option<[u8; 3]> = None;
    for x in from..to {
        let p = img.at(x, y_down);
        let p = [p[0], p[1], p[2]];
        if let Some(q) = prev {
            if (0..3).map(|k| p[k].abs_diff(q[k]) as u32).sum::<u32>() > 30 {
                out.push((x, p));
            }
        }
        prev = Some(p);
    }
    out
}

fn render_at(w: u32, h: u32, scale: f64) -> RgbaImage {
    let gpu = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = gpu.painter(FontSet::bundled().unwrap());
    let mut chrome = Chrome::new(&BTreeSet::new()).unwrap();
    chrome.register_icons(&mut painter, &gpu.device, &gpu.queue, &icons_dir());
    let state = ChromeState {
        scale,
        ..Default::default()
    };
    let list = {
        let mut m = |t: &str, px: f64| painter.measure(0, px as f32, t).unwrap_or(0.0) as f64;
        chrome.paint_list(w, h, &state, &mut m).unwrap()
    };
    gpu.render(&mut painter, &list, [1.0, 0.0, 1.0, 1.0])
        .unwrap()
        .0
}

/// MEASURED fresh full-screen captures of today (band-1920x1200, band-2560x1348): the
/// right region is 280 x scale, but its first 2 px are app background, so the drawn
/// card (the 278 px band) starts at 1642 / 2198 and the rail ends at 1712 at 1920.
#[test]
fn right_band_card_starts_where_today_draws_it() {
    for (w, h, s, card, rail_end) in [
        (1920u32, 1200u32, 1.0, 1642u32, Some(1712u32)),
        (2560, 1348, 1.3, 2198, None),
    ] {
        let img = render_at(w, h, s);
        let e = edges(&img, h / 2 + 37, w - 420, w);
        let first_card = e.iter().find(|(_, p)| p[0] >= 228).map(|(x, _)| *x);
        assert_eq!(first_card, Some(card), "{w}: {e:?}");
        if let Some(r) = rail_end {
            assert!(e.iter().any(|(x, _)| *x == r), "{w}: {e:?}");
        }
    }
}

/// Bug report (View > Theme stuck on light): the chrome painted with the Dark choice is
/// a different, darker picture than Light: the left tool panel and the right dock
/// both darken.
#[test]
fn dark_theme_chrome_pixels_differ_from_light() {
    let gfx = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = gfx.painter(FontSet::bundled().unwrap());
    let registry: BTreeSet<String> = ["new"].iter().map(|s| s.to_string()).collect();
    let mut chrome = Chrome::new(&registry).unwrap();
    let mut render = |chrome: &mut Chrome, theme: ThemeId| {
        let state = ChromeState {
            theme,
            ..Default::default()
        };
        let list = {
            let mut m = |t: &str, px: f64| painter.measure(0, px as f32, t).unwrap_or(0.0) as f64;
            chrome.paint_list(W, H, &state, &mut m).unwrap()
        };
        gfx.render(&mut painter, &list, [1.0, 0.0, 1.0, 1.0])
            .unwrap()
            .0
    };
    let light = render(&mut chrome, ThemeId::Light);
    let dark = render(&mut chrome, ThemeId::Dark);
    save(&light, "theme-light.png");
    save(&dark, "theme-dark.png");
    let luma = |p: [u8; 3]| p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32;
    let r = chrome.frame().regions;
    // Points low in the left tool panel (below its buttons) and the right dock.
    let (lp, rp) = (r.left, r.right);
    for (what, x, y) in [
        ("left panel", (lp[0] + lp[2]) / 2.0, lp[1] + 6.0),
        ("right dock", rp[2] - 20.0, rp[1] + 6.0),
    ] {
        let (l, d) = (at(&light, x, y), at(&dark, x, y));
        assert!(
            luma(d) + 150 < luma(l),
            "{what} at ({x}, {y}): dark {d:?} must be clearly darker than light {l:?}"
        );
    }
}

/// #1815 pixels: with labels off the hovered category's name tooltip is painted (menu
/// background) just under its button, and nothing is there without the hover; the
/// compact strip is 44 px of ribbon with the body starting under it.
#[test]
fn layout_preset_pixels() {
    let gfx = OffscreenGpu::new().expect("offscreen adapter");
    let mut painter = gfx.painter(FontSet::bundled().unwrap());
    let registry: BTreeSet<String> = BTreeSet::new();
    let mut chrome = Chrome::new(&registry).unwrap();
    chrome.register_icons(&mut painter, &gfx.device, &gfx.queue, &icons_dir());
    let mut render = |chrome: &mut Chrome, state: &ChromeState| {
        let list = {
            let mut m = |t: &str, px: f64| painter.measure(0, px as f32, t).unwrap_or(0.0) as f64;
            chrome.paint_list(W, H, state, &mut m).unwrap()
        };
        gfx.render(&mut painter, &list, [1.0, 0.0, 1.0, 1.0])
            .unwrap()
            .0
    };
    for (name, compact) in [("layout_labels_off", false), ("layout_compact", true)] {
        let state = ChromeState {
            toolbar_labels: compact,
            compact,
            ..Default::default()
        };
        let plain = render(&mut chrome, &state);
        save(&plain, &format!("{name}.png"));
        let cell = chrome
            .frame()
            .rect_of(&Target::Category("CPlanes".into()))
            .unwrap();
        let probe = ((cell[0] + cell[2]) / 2.0, cell[1] - 12.0);
        let tip_x = (cell[0] + cell[2]) / 2.0 - 20.0;
        let before = at(&plain, tip_x, probe.1 + 6.0);
        chrome.event(Input::PointerMove {
            x: (cell[0] + cell[2]) / 2.0,
            y: H as f64 - (cell[1] + cell[3]) / 2.0,
        });
        let hover = render(&mut chrome, &state);
        save(&hover, &format!("{name}_hover.png"));
        assert_ne!(
            before,
            at(&hover, tip_x, cell[1] - 6.0),
            "{name}: hover changes it"
        );
        assert!(
            close(at(&hover, tip_x, cell[1] - 6.0), tok("MENU_BG")),
            "{name}: tooltip under the button: {:?}",
            at(&hover, tip_x, cell[1] - 6.0)
        );
        chrome.event(Input::PointerMove { x: 640.0, y: 500.0 });
        if compact {
            let r = chrome.frame().regions;
            assert!((r.category[3] - r.category[1] - 44.0).abs() < 1e-9);
            assert!(close(
                at(&plain, 900.0, r.category[1] + 3.0),
                tok("RIBBON_BG")
            ));
        }
    }
}
