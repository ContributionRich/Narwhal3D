//! The AI Assistant panel, the dock card, the selected rail tab and the Properties rows
//! match today's Blender-hosted app (narwhal3d ai_assistant.panel_layout, ui.py right
//! band and _draw_properties_panel, rightpanel.property_rows). Each test goes red if
//! its parity fix is reverted.

use narwhal_host_chrome::panels::ai::panel_layout;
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

fn lay(c: &mut Chrome, s: &ChromeState) -> Vec<PaintOp> {
    let mut l = DrawList::new(W, H, 1).unwrap();
    c.layout(W, H, s, &mut measure, &mut l).unwrap();
    decode_v4(&l.finish().unwrap()).unwrap().ops
}

fn rgb(c: [u8; 3]) -> [f32; 4] {
    [
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
        1.0,
    ]
}

fn same(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1.5 / 255.0)
}

/// Bounding box of a Tris op and whether it is rounded (no vertex on a bbox corner).
fn tris_box(xy: &[f32]) -> ([f64; 4], bool) {
    let (xs, ys): (Vec<f32>, Vec<f32>) = xy.chunks(2).map(|p| (p[0], p[1])).unzip();
    let b = [
        xs.iter().cloned().fold(f32::MAX, f32::min),
        ys.iter().cloned().fold(f32::MAX, f32::min),
        xs.iter().cloned().fold(f32::MIN, f32::max),
        ys.iter().cloned().fold(f32::MIN, f32::max),
    ];
    let corner = xy
        .chunks(2)
        .any(|p| (p[0] - b[2]).abs() < 1e-3 && (p[1] - b[3]).abs() < 1e-3);
    (b.map(f64::from), !corner)
}

fn near(a: [f64; 4], b: [f64; 4], tol: f64) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < tol)
}

// MEASURED today's light tokens (screenshots + design.py).
const ACCENT: [u8; 3] = [38, 108, 226];
const ACCENT_SOFT: [u8; 3] = [217, 231, 255];
const APP_BG: [u8; 3] = [214, 222, 232];

#[test]
fn ai_layout_is_todays_panel_layout() {
    // MEASURED: narwhal3d.ai_assistant.panel_layout on these bodies (Python, 2026-12-21).
    let l = panel_layout([1335.0, 37.0, 1498.0, 802.0], 0.8);
    let want = [
        (l.title, [1343.0, 776.4, 1490.0, 794.8]),
        (l.connection, [1343.0, 749.2, 1490.0, 770.8]),
        (l.transcript, [1343.0, 180.2, 1490.0, 743.6]),
        (l.input, [1343.0, 105.8, 1490.0, 174.6]),
        (l.status, [1343.0, 77.0, 1490.0, 100.2]),
        (l.buttons[0], [1343.0, 45.8, 1388.8, 71.4]),
        (l.buttons[1], [1393.6, 45.8, 1439.4, 71.4]),
        (l.buttons[2], [1444.2, 45.8, 1490.0, 71.4]),
        (l.mode, [1435.6, 776.4, 1490.0, 792.4]),
    ];
    for (got, w) in want {
        assert!(near(got, w, 1e-6), "{got:?} != {w:?}");
    }
    let l = panel_layout([0.0, 0.0, 200.0, 300.0], 1.0);
    assert!(
        near(l.transcript, [10.0, 179.0, 190.0, 227.0], 1e-6),
        "{:?}",
        l.transcript
    );
    assert!(
        near(l.mode, [122.0, 268.0, 190.0, 288.0], 1e-6),
        "{:?}",
        l.mode
    );
}

#[test]
fn ai_panel_draws_todays_controls_where_panel_layout_puts_them() {
    let mut c = chrome();
    let s = ChromeState {
        dock_tab: DockTab::AiAssistant,
        ..Default::default()
    };
    let ops = lay(&mut c, &s);
    let texts: Vec<String> = ops
        .iter()
        .filter_map(|o| match o {
            PaintOp::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    for want in [
        "Build",
        "Choose a model in Settings",
        // today's transcript hint, wrapped to the canvas
        "Describe a design to build, or",
        "ask about selected objects.",
        "Type a message...",
        "Send",
        "New Chat",
        "Settings",
    ] {
        assert!(texts.iter().any(|t| t == want), "{want} in {texts:?}");
    }
    let body = c.panel_body().expect("panel body");
    let lay = panel_layout(body, s.scale);
    let send = c.frame().rect_of(&Target::AiSend).expect("Send");
    assert!(
        near(send, lay.buttons[0], 1.0),
        "{send:?} vs {:?}",
        lay.buttons[0]
    );
    let build = c.frame().rect_of(&Target::AiBuild).expect("Build switch");
    assert!(
        build[2] <= lay.mode[2] + 1.0 && build[3] <= lay.title[3] + 1.0,
        "{build:?}"
    );
    // The message box is a rounded field over the input rect.
    assert!(
        ops.iter().any(|o| matches!(o, PaintOp::Tris { xy, .. }
            if { let (b, round) = tris_box(xy); round && near(b, lay.input, 1.5) })),
        "a rounded message box at {:?}",
        lay.input
    );
}

#[test]
fn dock_is_an_inset_rounded_card_on_the_app_background() {
    let mut c = chrome();
    let s = ChromeState {
        dock_tab: DockTab::Properties,
        ..Default::default()
    };
    let ops = lay(&mut c, &s);
    // The band behind the card is APP_BG out to the window's right edge.
    assert!(
        ops.iter().any(|o| matches!(o, PaintOp::Rect { rect, color }
            if rect[2] >= W as f32 && same(*color, rgb(APP_BG)))),
        "an APP_BG band to the window edge"
    );
    // The card stops short of the right edge by today's ~2 px, with rounded corners,
    // and spans the rail and the panel.
    let tab = c
        .frame()
        .rect_of(&Target::DockTab(DockTab::Properties))
        .expect("tab");
    let card = ops.iter().find_map(|o| match o {
        PaintOp::Tris { xy, .. } => {
            let (b, round) = tris_box(xy);
            (round && b[2] < W as f64 && b[0] <= tab[0] + 1.0 && b[2] - b[0] > 150.0).then_some(b)
        }
        _ => None,
    });
    let card = card.expect("a rounded dock card");
    let gap = W as f64 - card[2];
    assert!((2.0..=4.0).contains(&gap), "card right gap {gap}");
}

#[test]
fn selected_rail_tab_is_tinted_with_a_left_accent_bar() {
    let mut c = chrome();
    let s = ChromeState {
        dock_tab: DockTab::Properties,
        ..Default::default()
    };
    let ops = lay(&mut c, &s);
    let tab = c
        .frame()
        .rect_of(&Target::DockTab(DockTab::Properties))
        .expect("tab")
        .map(|v| v as f32);
    let inside = |r: &[f32; 4]| {
        r[0] >= tab[0] - 0.5 && r[2] <= tab[2] + 0.5 && r[1] >= tab[1] - 0.5 && r[3] <= tab[3] + 0.5
    };
    assert!(
        ops.iter().any(|o| matches!(o, PaintOp::Rect { rect, color }
            if inside(rect) && same(*color, rgb(ACCENT_SOFT)) && rect[2] - rect[0] > 20.0)),
        "a soft accent fill on the selected tab"
    );
    assert!(
        ops.iter().any(|o| matches!(o, PaintOp::Rect { rect, color }
            if inside(rect) && same(*color, rgb(ACCENT))
                && (rect[0] - tab[0]).abs() < 0.5 && (rect[2] - rect[0] - 3.0).abs() < 0.5)),
        "a 3 px accent bar on the selected tab's left edge"
    );
}

fn boxy() -> SelectedObject {
    SelectedObject {
        name: "Box1".into(),
        type_name: "polysurface".into(),
        layer: "Default".into(),
        display_color_source: "layer".into(),
        linetype: "Continuous".into(),
        linetype_source: "layer".into(),
        linetype_scale: "1.0".into(),
        print_color_source: "layer".into(),
        print_width_source: "layer".into(),
        print_width: "0.0".into(),
        no_print: "No".into(),
        material: "By Layer".into(),
        geometry: vec![
            ("Type".into(), "polysurface".into()),
            (
                "Description".into(),
                "closed solid polysurface with 6 surfaces.".into(),
            ),
            ("Faces".into(), "6".into()),
            ("Edges".into(), "12".into()),
            ("Vertices".into(), "8".into()),
            ("Face types".into(), "PLANE 6".into()),
            ("Airtight".into(), "yes".into()),
            (
                "Representation".into(),
                "analytic (exportable as surfaces)".into(),
            ),
            ("Source".into(), "rebuilt from its recipe (OCCT)".into()),
        ],
        ..Default::default()
    }
}

fn labels(rows: &[PropRow]) -> Vec<String> {
    rows.iter()
        .map(|r| match r {
            PropRow::Text { label, .. } => label.clone(),
            PropRow::Blank => "".into(),
            PropRow::Details => "[Details]".into(),
        })
        .collect()
}

#[test]
fn properties_rows_are_todays_rows_in_todays_order() {
    let rows = property_rows(&[boxy()], &[]);
    // MEASURED narwhal3d rightpanel.property_rows + ui.properties_rows (one object);
    // Material is the native extra after today's rows.
    assert_eq!(
        labels(&rows),
        [
            "Type",
            "Name",
            "Layer",
            "Display Color source",
            "Display Color",
            "Linetype",
            "Linetype source",
            "Linetype scale",
            "Print source",
            "Print width source",
            "Print color",
            "Print width",
            "No print",
            "Material",
            "",
            "Description",
            "Faces",
            "Edges",
            "Vertices",
            "Face types",
            "Airtight",
            "Representation",
            "Source",
            "",
            "[Details]",
        ]
    );
    let value = |k: &str| {
        rows.iter()
            .find_map(|r| match r {
                PropRow::Text { label, value, .. } if label == k => Some(value.clone()),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(value("Display Color"), "(0, 0, 0)");
    assert_eq!(value("Face types"), "PLANE 6");
    let mut other = boxy();
    other.layer = "Holes".into();
    other.linetype_scale.clear();
    let rows = property_rows(&[boxy(), other], &[]);
    let l = labels(&rows);
    assert_eq!(l[0], "Selected");
    assert!(
        !l.contains(&"Description".to_string()),
        "no geometry block for many"
    );
    let value = |k: &str| {
        rows.iter()
            .find_map(|r| match r {
                PropRow::Text { label, value, .. } if label == k => Some(value.clone()),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(value("Layer"), "varies");
    assert_eq!(value("Type"), "polysurface");
}

#[test]
fn properties_draw_dim_labels_and_muted_values() {
    let mut c = chrome();
    let s = ChromeState {
        dock_tab: DockTab::Properties,
        selection: vec![boxy()],
        ..Default::default()
    };
    let ops = lay(&mut c, &s);
    let text = |want: &str| {
        ops.iter()
            .find_map(|o| match o {
                PaintOp::Text {
                    text,
                    color,
                    x,
                    y,
                    size,
                    ..
                } if text == want => Some((*color, *x, *y, *size)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{want} drawn"))
    };
    let (label, lx, ly, size) = text("Faces");
    let (value, vx, vy, _) = text("12");
    // views.LAYER_DIM labels, 11 px text, values one 84 px label column to the right.
    assert!(same(label, rgb([0x9A, 0x9A, 0x9A])), "{label:?}");
    assert!(!same(value, label), "values are not label grey");
    assert!((size - 11.0).abs() < 1e-3, "{size}");
    assert!((vx - lx - 79.0).abs() < 1.0, "label column {}", vx - lx);
    // "12" is the Edges value, the row under Faces: one 26 px row apart.
    assert!((ly - vy - 26.0).abs() < 1e-3, "rows {ly} {vy}");
    assert!(
        c.frame().rect_of(&Target::PropertiesDetails).is_some(),
        "Details button"
    );
}

/// Every panel control that answers a click shows the pointer over it: the drawing
/// with the pointer on the control differs from the drawing without it.
#[test]
fn panel_controls_light_up_under_the_pointer() {
    let cases: Vec<(ChromeState, Box<dyn Fn(&Target) -> bool>)> = vec![
        (
            ChromeState {
                dock_tab: DockTab::BugReport,
                ..Default::default()
            },
            Box::new(|t| {
                matches!(
                    t,
                    Target::ReportCategory | Target::ReportText | Target::ReportSubmit
                )
            }),
        ),
        (
            ChromeState {
                dock_tab: DockTab::Layers,
                osnap: vec![("End".into(), true, 0), ("Near".into(), false, 1)],
                ..Default::default()
            },
            Box::new(|t| matches!(t, Target::LayerSearch | Target::OsnapRow(_))),
        ),
        (
            ChromeState {
                dock_tab: DockTab::Properties,
                selection: vec![boxy()],
                ..Default::default()
            },
            Box::new(|t| matches!(t, Target::Property(_))),
        ),
    ];
    let mut seen = 0;
    let mut names: Vec<String> = Vec::new();
    for (s, wanted) in cases {
        let mut c = chrome();
        let rest = lay(&mut c, &s);
        let targets: Vec<(Rect, Target)> = c
            .frame()
            .hits
            .iter()
            .filter(|(_, t)| wanted(t))
            .cloned()
            .collect();
        assert!(!targets.is_empty(), "{:?}: no controls drawn", s.dock_tab);
        let mut done = BTreeSet::new();
        for (r, t) in targets {
            if !done.insert(format!("{t:?}")) {
                continue;
            }
            let (x, y) = ((r[0] + r[2]) / 2.0, H as f64 - (r[1] + r[3]) / 2.0);
            c.event(Input::PointerMove { x, y });
            assert_eq!(c.hover(), Some(&t), "pointer reaches {t:?}");
            let lit = lay(&mut c, &s);
            assert_ne!(rest, lit, "{t:?} must show hover");
            c.event(Input::PointerMove {
                x: -1.0e6,
                y: -1.0e6,
            });
            seen += 1;
            names.push(format!("{t:?}"));
        }
    }
    for want in [
        "ReportCategory",
        "ReportText",
        "ReportSubmit",
        "LayerSearch",
        "OsnapRow",
        "Property",
    ] {
        assert!(
            names.iter().any(|n| n.starts_with(want)),
            "{want} not checked: {names:?}"
        );
    }
    assert!(seen >= 6, "{seen} controls checked");
}

/// A light's On geometry row is the one editable geometry row (the light on/off toggle);
/// the others stay plain.
#[test]
fn a_lights_on_row_is_editable() {
    let mut light = boxy();
    light.geometry = vec![
        ("Type".into(), "point light".into()),
        ("On".into(), "yes".into()),
        ("Location".into(), "1,2,3".into()),
    ];
    let rows = property_rows(&[light], &[]);
    let field = |k: &str| {
        rows.iter()
            .find_map(|r| match r {
                PropRow::Text { label, field, .. } if label == k => Some(*field),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(field("On"), Some(PropField::LightOn));
    assert_eq!(field("Location"), None);
}
