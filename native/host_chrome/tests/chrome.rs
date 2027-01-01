//! Headless layout and event tests: golden boxes, clicks -> actions, menu open/close.
//! Text is measured with a fixed advance so boxes are deterministic.

use narwhal_host_chrome::content::MenuRow;
use narwhal_host_chrome::*;
use narwhal_ui_core::draw_list::DrawList;
use narwhal_ui_paint_wgpu::{decode_v4, PaintOp};
use std::collections::BTreeSet;

const W: u32 = 1600;
const H: u32 = 900;

fn measure(text: &str, px: f64) -> f64 {
    text.chars().count() as f64 * px * 0.5
}

fn registry() -> BTreeSet<String> {
    [
        "new", "open", "save", "import", "undo", "redo", "line", "circle",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

fn layers() -> Vec<LayerRow> {
    vec![
        LayerRow {
            depth: 0,
            id: 3,
            name: "Default".into(),
            color: [0, 0, 0],
            visible: true,
            locked: false,
        },
        LayerRow {
            depth: 0,
            id: 7,
            name: "Layer 01".into(),
            color: [200, 30, 30],
            visible: false,
            locked: true,
        },
        LayerRow {
            depth: 0,
            id: 9,
            name: "Layer 02".into(),
            color: [30, 160, 40],
            visible: true,
            locked: false,
        },
    ]
}

fn state() -> ChromeState {
    ChromeState {
        layers: layers(),
        current_layer: Some(3),
        ..Default::default()
    }
}

/// [`state`] in the standard layout with labels (the default is compact, #1815).
fn standard() -> ChromeState {
    ChromeState {
        compact: false,
        toolbar_labels: true,
        ..state()
    }
}

fn lay(c: &mut Chrome, s: &ChromeState) -> Vec<PaintOp> {
    let mut l = DrawList::new(W, H, 1).unwrap();
    c.layout(W, H, s, &mut measure, &mut l).unwrap();
    decode_v4(&l.finish().unwrap()).unwrap().ops
}

/// Window (y-down) point at the centre of a list-coordinate rect.
fn centre(r: Rect) -> (f64, f64) {
    ((r[0] + r[2]) / 2.0, H as f64 - (r[1] + r[3]) / 2.0)
}

fn click(c: &mut Chrome, r: Rect, button: PointerButton) -> Vec<Action> {
    let (x, y) = centre(r);
    c.event(Input::PointerDown { x, y, button })
}

fn texts(ops: &[PaintOp]) -> Vec<String> {
    ops.iter()
        .filter_map(|o| match o {
            PaintOp::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_osnap_panel_sits_under_the_tool_grid_and_toggles_rows() {
    let mut c = Chrome::new(&registry()).unwrap();
    let mut st = state();
    st.osnap = vec![
        ("End".into(), true, 1),
        ("Near".into(), false, 5),
        ("Disable".into(), false, 11),
    ];
    let ops = lay(&mut c, &st);
    let t = texts(&ops);
    assert!(["Osnap", "End", "Near", "Disable"]
        .iter()
        .all(|w| t.iter().any(|x| x == w)));
    let band = Chrome::regions(W, H, 1.0).left;
    // The card inside the band (MEASURED: 3 px from the window edge, 3 above the bar).
    let left = [band[0] + 3.0, band[1] + 3.0, band[2], band[3]];
    // MEASURED today's app at scale 1: header 24, rows 20 from 5 under it, pad 11.
    let top = left[1] + 24.0 + 3.0 * 20.0 + 11.0;
    let row = c.frame().rect_of(&Target::OsnapRow(5)).unwrap();
    assert_eq!(
        row,
        [
            left[0],
            top - 24.0 - 5.0 - 40.0,
            left[2],
            top - 24.0 - 5.0 - 20.0
        ]
    );
    // The tool grid ends at the panel's top.
    let tools: Vec<Rect> = (0..40)
        .filter_map(|i| c.frame().rect_of(&Target::Tool(i)))
        .collect();
    assert!(!tools.is_empty());
    assert!(tools.iter().all(|r| r[1] >= top - 1e-9), "{tools:?}");
    assert_eq!(
        click(&mut c, row, PointerButton::Left),
        vec![Action::ToggleOsnap(5), Action::Redraw]
    );
    // A tall panel (capped at 60 % of the space) pushes the grid up: no tool under it.
    st.osnap = (0..20).map(|k| (format!("R{k}"), false, k)).collect();
    lay(&mut c, &st);
    let header = left[3] - 30.0;
    let cap = left[1] + (header - left[1]) * 0.6;
    let tools: Vec<Rect> = (0..60)
        .filter_map(|i| c.frame().rect_of(&Target::Tool(i)))
        .collect();
    assert!(tools.iter().all(|r| r[1] >= cap - 1e-9), "{cap} {tools:?}");
    assert!(
        c.frame().rect_of(&Target::OsnapRow(19)).is_none(),
        "clipped rows"
    );
    // No rows: no panel.
    st.osnap.clear();
    lay(&mut c, &st);
    assert!(c.frame().rect_of(&Target::OsnapRow(5)).is_none());
}

#[test]
fn the_bars_never_shrink_below_scale_one() {
    // MEASURED today's app at 1280 x 800: panels at ~0.65, menu bar 26 and status 37
    // (its dark band 35: Blender's area edge takes 2 px).
    let r = Chrome::regions(W, H, 0.65);
    assert_eq!(r.menubar[3] - r.menubar[1], 26.0);
    assert_eq!(r.status[3] - r.status[1], 35.0);
    assert!(r.left[2] < 124.0, "the panels still shrink");
    let r = Chrome::regions(W, H, 1.3);
    assert!((r.menubar[3] - r.menubar[1] - 26.0 * 1.3).abs() < 1e-9);
}

#[test]
fn regions_match_the_app_metrics() {
    let r = Chrome::regions(W, H, 1.0);
    assert_eq!(r.menubar, [0.0, 874.0, 1600.0, 900.0]);
    assert_eq!(r.category, [0.0, 796.0, 1600.0, 874.0]);
    assert_eq!(r.console, [0.0, 721.0, 1600.0, 796.0]);
    // MEASURED today's app at 1920 x 1048 and 2560 x 1348: the status bar's dark band
    // is 35 px (x scale) of 37; the left panel ends at 124 px; the body (panels and
    // panes) starts 6 px under the console box (its bottom margin 5 x scale).
    assert_eq!(r.status, [0.0, 0.0, 1600.0, 35.0]);
    assert_eq!(r.left, [0.0, 35.0, 124.0, 720.0]);
    assert_eq!(r.right, [1320.0, 35.0, 1600.0, 720.0]);
    assert_eq!(r.viewport, [124.0, 35.0, 1320.0, 720.0]);
    let r2 = Chrome::regions(W * 2, H * 2, 2.0);
    assert_eq!(r2.menubar, [0.0, 1748.0, 3200.0, 1800.0]);
    assert_eq!(r2.right, [2640.0, 72.0, 3200.0, 1446.0]);
    // Today at 1920 x 1048 (scale 1) and 2560 x 1348 (1.3): the body's top edge is at
    // 180 and 232 px from the window top (y down), the left panel ends at 124 / 162.
    let a = Chrome::regions(1920, 1048, 1.0);
    assert_eq!(1048.0 - a.viewport[3], 180.0);
    assert_eq!(1048.0 - a.status[3], 1013.0);
    assert_eq!(a.left[2], 124.0);
    let b = Chrome::regions(2560, 1348, 1.3);
    assert_eq!(1348.0 - b.viewport[3], 232.0);
    assert_eq!(b.left[2], 162.0);
    assert_eq!((1348.0 - b.status[3]).round(), 1302.0);
    // A window narrower than both docks never inverts the viewport.
    let tiny = Chrome::regions(300, 400, 1.0);
    assert!(tiny.viewport[2] >= tiny.viewport[0]);
}

#[test]
fn menus_come_from_ui_core_content() {
    let c = Chrome::new(&registry()).unwrap();
    let titles: Vec<&str> = c.menus().iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(
        titles,
        [
            "File",
            "Edit",
            "View",
            "Curve",
            "Surface",
            "SubD",
            "Solid",
            "Mesh",
            "Drafting",
            "Transform",
            "Analyze",
            "Render",
            "Tools",
            "Window",
            "Help"
        ]
    );
    let file = &c.menus()[0].1;
    assert_eq!(
        file[0],
        MenuRow::Item {
            label: "New...".into(),
            command: Some("new".into()),
            enabled: true
        }
    );
    match &file[2] {
        MenuRow::Item {
            command, enabled, ..
        } => {
            assert_eq!(command.as_deref(), Some("revert"));
            assert!(!enabled, "an unregistered command is disabled");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(c.toolbar_tabs().len(), 15);
    assert_eq!(c.toolbar_tabs()[0].0, "Standard");
}

#[test]
fn golden_boxes() {
    let mut c = Chrome::new(&registry()).unwrap();
    lay(&mut c, &standard());
    let f = c.frame();
    // Menubar titles: 4 px start, 7.5 px pad either side (MEASURED today's topbar),
    // measured 11 px text.
    assert_eq!(
        f.rect_of(&Target::MenuTitle(0)),
        Some([4.0, 875.0, 41.0, 900.0])
    );
    assert_eq!(
        f.rect_of(&Target::MenuTitle(1)),
        Some([41.0, 875.0, 78.0, 900.0])
    );
    // Category strip: 7 px pad, 80 px buttons, 3 px gaps.
    assert_eq!(
        f.rect_of(&Target::Category("Standard".into())),
        Some([7.0, 803.0, 87.0, 867.0])
    );
    assert_eq!(
        f.rect_of(&Target::Category("CPlanes".into())),
        Some([90.0, 803.0, 170.0, 867.0])
    );
    // Tool grid: 30 px header, 4 px pad, 35 px cells, 3 px gaps, 3 columns.
    assert_eq!(f.rect_of(&Target::Tool(0)), Some([7.0, 651.0, 42.0, 686.0]));
    assert_eq!(
        f.rect_of(&Target::Tool(1)),
        Some([45.0, 651.0, 80.0, 686.0])
    );
    assert_eq!(f.rect_of(&Target::Tool(3)), Some([7.0, 613.0, 42.0, 648.0]));
    // Dock rail: 72 px wide, 63 px pitch from the band top.
    assert_eq!(
        f.rect_of(&Target::DockTab(DockTab::Layers)),
        Some([1320.0, 657.0, 1392.0, 720.0])
    );
    assert_eq!(
        f.rect_of(&Target::DockTab(DockTab::Properties)),
        Some([1320.0, 594.0, 1392.0, 657.0])
    );
    // Layers: below the 34 px title, the search field (26 px + 6 px pads, as the
    // Python app), a 24 px header, 26 px rows; columns from ui_core.
    let name = f.rect_of(&Target::LayerCell { id: 3, column: 0 }).unwrap();
    assert_eq!(name, [1392.0, 598.0, 1500.0, 624.0]);
    let eye = f.rect_of(&Target::LayerCell { id: 7, column: 3 }).unwrap();
    assert_eq!(eye, [1540.0, 572.0, 1560.0, 598.0]);
    let menu = f.rect_of(&Target::LayerCell { id: 9, column: 5 }).unwrap();
    // The dock card stops 2 px short of the window edge (MEASURED at scale 1 and 1.3).
    assert_eq!(menu, [1580.0, 546.0, 1598.0, 572.0]);
}

#[test]
fn clicks_become_actions() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = state();
    lay(&mut c, &s);
    let f = c.frame().clone();
    let r = |t: Target| f.rect_of(&t).unwrap();
    assert_eq!(
        click(
            &mut c,
            r(Target::Category("Set View".into())),
            PointerButton::Left
        ),
        [Action::SetToolbarTab("Set View".into()), Action::Redraw]
    );
    // Standard is today's favorites (SIDEBAR): Circle (left), Polyline's right-click
    // alternate (Lines, unregistered) and an unregistered Cancel.
    assert_eq!(
        click(&mut c, r(Target::Tool(4)), PointerButton::Left),
        [Action::RunCommand("circle".into())]
    );
    assert_eq!(
        click(&mut c, r(Target::Tool(2)), PointerButton::Right),
        [Action::NotImplemented("lines".into())]
    );
    assert_eq!(
        click(&mut c, r(Target::Tool(0)), PointerButton::Left),
        [Action::NotImplemented("cancel".into())]
    );
    assert_eq!(
        click(
            &mut c,
            r(Target::DockTab(DockTab::Properties)),
            PointerButton::Left
        ),
        [Action::SetDockTab(DockTab::Properties), Action::Redraw]
    );
    let cell = |id, column| r(Target::LayerCell { id, column });
    assert_eq!(
        click(&mut c, cell(7, 0), PointerButton::Left),
        [Action::LayerNamePress(7)]
    );
    assert_eq!(
        click(&mut c, cell(7, 1), PointerButton::Left),
        [Action::SetCurrentLayer(7)]
    );
    assert_eq!(
        click(&mut c, cell(7, 2), PointerButton::Left),
        [Action::PickLayerColor(7)]
    );
    assert_eq!(
        click(&mut c, cell(7, 3), PointerButton::Left),
        [Action::ToggleLayerVisible(7)]
    );
    assert_eq!(
        click(&mut c, cell(9, 4), PointerButton::Left),
        [Action::ToggleLayerLocked(9)]
    );
    assert_eq!(
        click(&mut c, cell(9, 5), PointerButton::Left),
        [Action::OpenLayerMenu(9)]
    );
    assert_eq!(
        click(&mut c, cell(3, 0), PointerButton::Right),
        [Action::OpenLayerMenu(3)]
    );
    // The viewport is not chrome; panel background is.
    assert!(click(&mut c, f.regions.viewport, PointerButton::Left).is_empty());
    assert_eq!(
        click(&mut c, [1400.0, 40.0, 1401.0, 41.0], PointerButton::Left),
        [Action::Consumed]
    );
}

/// MEASURED today at 2560 x 1348 (scale 1.3, menus/01 File): dropdown rows are 25 px
/// apart (Blender's UI_UNIT_Y = round(18 x 1.3) + 2), not 20 x 1.3 = 26.
#[test]
fn dropdown_rows_follow_blenders_unit_at_scale_1_3() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = ChromeState {
        scale: 1.3,
        ..state()
    };
    lay(&mut c, &s);
    let file = c.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    click(&mut c, file, PointerButton::Left);
    lay(&mut c, &s);
    let new_row = c.frame().rect_of(&Target::MenuRow(vec![0, 0])).unwrap();
    let open_row = c.frame().rect_of(&Target::MenuRow(vec![0, 1])).unwrap();
    assert_eq!(new_row[3] - new_row[1], 25.0);
    assert_eq!(new_row[1] - open_row[1], 25.0);
    assert_eq!(
        metrics::menu_row_h(1.0),
        20.0,
        "scale 1 keeps the measured 20 px"
    );
}

/// MEASURED today (menus/03 View at scale 1.3): a submenu arrow is Blender's filled
/// right arrow, about 8 px tall and 6.5 px wide, the text colour at 56 % opacity.
#[test]
fn submenu_arrows_are_todays_soft_triangles() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = ChromeState {
        scale: 1.3,
        ..state()
    };
    lay(&mut c, &s);
    let view = c.frame().rect_of(&Target::MenuTitle(2)).unwrap();
    click(&mut c, view, PointerButton::Left);
    let ops = lay(&mut c, &s);
    let arrows: Vec<(f32, f32)> = ops
        .iter()
        .filter_map(|o| match o {
            PaintOp::Tris { xy, color } if xy.len() == 6 && (color[3] - 0.56).abs() < 0.01 => {
                Some((xy[4] - xy[0], xy[1] - xy[3]))
            }
            _ => None,
        })
        .collect();
    assert!(!arrows.is_empty(), "View has submenus");
    for (w, h) in arrows {
        assert!(
            (w - 6.5).abs() < 0.01 && (h - 7.8).abs() < 0.01,
            "{w} x {h}"
        );
    }
}

/// MEASURED today (menus/menus 01): a greyed row's label is the row text at half
/// opacity (#8F969E over white), not the paler TEXT_DISABLED; enabled rows keep TEXT.
#[test]
fn greyed_menu_rows_are_todays_half_opacity_text() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = state();
    lay(&mut c, &s);
    let file = c.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    click(&mut c, file, PointerButton::Left);
    let ops = lay(&mut c, &s);
    let colour = |want: &str| {
        ops.iter()
            .find_map(|o| match o {
                PaintOp::Text { text, color, .. } if text.replace('&', "") == want => Some(*color),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{want} drawn"))
    };
    let text = narwhal_ui_core::theme::token_rgb(s.theme, "TEXT").unwrap();
    let rgb = |c: [f32; 4]| [c[0], c[1], c[2]].map(|v| (v * 255.0).round() as u8);
    let revert = colour("Revert");
    assert_eq!(rgb(revert), text, "greyed: the row text colour");
    assert!(
        (revert[3] - 0.5).abs() < 1e-6,
        "at half opacity: {revert:?}"
    );
    let new = colour("New...");
    assert_eq!((rgb(new), new[3]), (text, 1.0), "enabled rows unchanged");
}

#[test]
fn menu_open_navigate_and_close() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = state();
    lay(&mut c, &s);
    let file = c.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    assert_eq!(
        click(&mut c, file, PointerButton::Left),
        [Action::MenuOpened("File".into()), Action::Redraw]
    );
    assert_eq!(c.open_menu(), Some(&[0usize][..]));
    let ops = lay(&mut c, &s);
    assert!(texts(&ops).contains(&"Save As...".to_string()));
    let new_row = c.frame().rect_of(&Target::MenuRow(vec![0, 0])).unwrap();
    // MEASURED today: the panel's border is 1 px left of the title's inset highlight and
    // overlaps the bar's last MENU_OVERLAP px; the first row starts MENU_PAD_TOP below.
    assert_eq!(new_row[0], file[0] + metrics::MENU_TITLE_INSET_X);
    assert_eq!(
        new_row[3],
        file[1] + metrics::MENU_OVERLAP - metrics::MENU_PAD_TOP
    );
    // Disabled row: says not implemented, closes.
    let revert = c.frame().rect_of(&Target::MenuRow(vec![0, 2])).unwrap();
    assert_eq!(
        click(&mut c, revert, PointerButton::Left),
        [
            Action::MenuNotImplemented("Revert".into()),
            Action::MenuClosed,
            Action::Redraw
        ]
    );
    assert_eq!(c.open_menu(), None);
    // Reopen; hovering another title switches menus.
    lay(&mut c, &s);
    click(&mut c, file, PointerButton::Left);
    lay(&mut c, &s);
    let edit = c.frame().rect_of(&Target::MenuTitle(1)).unwrap();
    let (x, y) = centre(edit);
    assert_eq!(
        c.event(Input::PointerMove { x, y }),
        [Action::MenuOpened("Edit".into()), Action::Redraw]
    );
    lay(&mut c, &s);
    // Edit > History is a submenu: hovering opens it, its Undo runs.
    let history = c.frame().rect_of(&Target::MenuRow(vec![1, 0])).unwrap();
    let (x, y) = centre(history);
    assert!(c
        .event(Input::PointerMove { x, y })
        .contains(&Action::Redraw));
    assert_eq!(c.open_menu(), Some(&[1usize, 0][..]));
    lay(&mut c, &s);
    let undo = c.frame().rect_of(&Target::MenuRow(vec![1, 0, 0])).unwrap();
    assert!(
        undo[0] >= history[2] - 1.0,
        "submenu opens to the right of its row"
    );
    assert_eq!(
        undo[3], history[3],
        "submenu's first row lines up with its parent row"
    );
    // Escape closes the submenu AND the menu (MEASURED today, edge hunt mouse
    // wheel_regions 10: a hover-opened submenu + Escape leaves no menu open).
    assert_eq!(c.event(Input::Escape), [Action::MenuClosed, Action::Redraw]);
    assert_eq!(c.open_menu(), None);
    assert_eq!(c.event(Input::Escape), []);
    // Reopen to History > Undo and click it.
    lay(&mut c, &s);
    click(&mut c, edit, PointerButton::Left);
    lay(&mut c, &s);
    click(&mut c, history, PointerButton::Left);
    lay(&mut c, &s);
    let undo = c.frame().rect_of(&Target::MenuRow(vec![1, 0, 0])).unwrap();
    assert_eq!(
        click(&mut c, undo, PointerButton::Left),
        [
            Action::RunCommand("undo".into()),
            Action::MenuClosed,
            Action::Redraw
        ]
    );
    // A click outside an open menu closes it and is consumed (never reaches the viewport).
    lay(&mut c, &s);
    click(&mut c, file, PointerButton::Left);
    lay(&mut c, &s);
    let vp = c.frame().regions.viewport;
    assert_eq!(
        click(&mut c, vp, PointerButton::Left),
        [Action::MenuClosed, Action::Redraw]
    );
    lay(&mut c, &s);
    assert!(c
        .frame()
        .hits
        .iter()
        .all(|(_, t)| !matches!(t, Target::MenuRow(_))));
}

#[test]
fn properties_and_unbuilt_panels() {
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    s.dock_tab = DockTab::Properties;
    s.document_info = "Document: 8 objects, units 2".into();
    let t = texts(&lay(&mut c, &s));
    assert!(
        t.contains(&"No object selected".to_string()),
        "today's empty state"
    );
    assert!(
        !t.contains(&s.document_info),
        "no raw document summary: {t:?}"
    );
    s.selection = vec![SelectedObject {
        name: "Box".into(),
        type_name: "polysurface".into(),
        layer: "Layer 01".into(),
        color: [200, 30, 30],
        display_color_source: "layer".into(),
        linetype: "Dashed".into(),
        print_width: "0.35".into(),
        geometry: vec![("Face types".into(), "PLANE 2, CYLINDER 1".into())],
        ..Default::default()
    }];
    let t = texts(&lay(&mut c, &s));
    for want in [
        "Box",
        "polysurface",
        "PLANE 2, CYLINDER 1",
        "Layer 01",
        "(200, 30, 30)",
        "Dashed",
        "0.35",
        "Print width",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    // Every editable row is clickable: a click asks the host to edit that field.
    for field in [
        PropField::Name,
        PropField::Layer,
        PropField::Color,
        PropField::Linetype,
        PropField::Material,
        PropField::PrintColor,
        PropField::PrintWidth,
    ] {
        let r = c.frame().rect_of(&Target::Property(field)).expect("a row");
        assert_eq!(
            click(&mut c, r, PointerButton::Left),
            vec![Action::EditProperty(field)]
        );
    }
    s.selection.push(SelectedObject {
        name: "Cyl".into(),
        layer: "Layer 01".into(),
        color: [0, 0, 0],
        linetype: "Dashed".into(),
        print_width: "0.35".into(),
        ..Default::default()
    });
    let t = texts(&lay(&mut c, &s));
    assert!(t.contains(&"2 objects".to_string()));
    assert!(
        !t.contains(&"PLANE 2, CYLINDER 1".to_string()),
        "no geometry block for many"
    );
    // Name, Type, Display Color source, Display Color differ.
    assert_eq!(t.iter().filter(|x| *x == "varies").count(), 4, "{t:?}");
    assert!(
        t.contains(&"Layer 01".to_string()),
        "a shared value is shown"
    );
}

/// The AI Assistant panel: the conversation, the message box and Send, the approval
/// card, the settings; panel-only actions apply to the state, typing edits the field.
#[test]
fn ai_panel_converses_and_asks_before_changes() {
    use narwhal_host_chrome::panels::ai::AiKey;
    use narwhal_host_chrome::panels::dialog::DialogKey;
    use narwhal_host_chrome::AiField;
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    s.dock_tab = DockTab::AiAssistant;
    s.ai.lines = vec![
        ("user".into(), "make a box".into()),
        ("assistant".into(), "Building it.".into()),
    ];
    let t = texts(&lay(&mut c, &s));
    for want in [
        "Settings",
        "You",
        "make a box",
        "AI \u{b7} unverified",
        "Building it.",
        "Send",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    assert!(
        !t.iter().any(|x| x == "Approve once"),
        "no card without a change"
    );
    let f = c.frame().clone();
    let r = |f: &narwhal_host_chrome::Frame, t: Target| f.rect_of(&t).expect("drawn");
    assert_eq!(
        click(
            &mut c,
            r(&f, Target::AiField(AiField::Message)),
            PointerButton::Left
        ),
        [Action::AiFocus(Some(AiField::Message)), Action::Redraw]
    );
    assert_eq!(
        click(&mut c, r(&f, Target::AiSend), PointerButton::Left),
        [Action::AiSend, Action::Redraw]
    );
    // Typing: ignored without focus; Enter in the message box asks to send.
    assert_eq!(s.ai.key(&DialogKey::Char('x')), AiKey::Ignored);
    assert!(s.ai.apply(&Action::AiFocus(Some(AiField::Message))));
    for k in ['h', 'i', 'x'] {
        assert_eq!(s.ai.key(&DialogKey::Char(k)), AiKey::Used);
    }
    s.ai.key(&DialogKey::Backspace);
    assert_eq!(s.ai.message, "hi");
    assert_eq!(s.ai.key(&DialogKey::Enter), AiKey::Send);
    // The approval card.
    s.ai.review = Some("Approve AI change: Box (box Box)".into());
    let t = texts(&lay(&mut c, &s));
    for want in ["Approve once", "Reject"] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    assert!(
        t.iter().any(|x| x.starts_with("Approve AI change")),
        "the card (wrapped to the dock): {t:?}"
    );
    let f = c.frame().clone();
    for allow in [true, false] {
        assert_eq!(
            click(&mut c, r(&f, Target::AiDecide(allow)), PointerButton::Left),
            [Action::AiDecide(allow), Action::Redraw]
        );
    }
    // Settings: provider cycles, fields edit, consent toggles, Save is the host's.
    s.ai.providers = vec![("a".into(), "Alpha".into()), ("b".into(), "Beta".into())];
    assert!(s.ai.apply(&Action::AiToggleSettings));
    let t = texts(&lay(&mut c, &s));
    for want in [
        "Provider: Alpha",
        "Model: ",
        "API key: variable not set",
        "Refresh models",
        "No models discovered \u{2014} enter an ID below",
        "[ ] Allow unencrypted remote HTTP",
        "Build: off",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    let f = c.frame().clone();
    for (target, want) in [
        (Target::AiRefresh, Action::AiRefreshModels),
        (Target::AiInsecure, Action::AiToggleInsecure),
        (Target::AiBuild, Action::AiToggleBuild),
        (Target::AiModels, Action::ToggleDropdown),
        (Target::AiProvider, Action::AiNextProvider),
        (Target::AiConsent, Action::AiToggleConsent),
        (Target::AiSave, Action::AiSaveSettings),
        (Target::AiCancel, Action::AiCancelSettings),
        (
            Target::AiField(AiField::Model),
            Action::AiFocus(Some(AiField::Model)),
        ),
    ] {
        assert_eq!(
            click(&mut c, r(&f, target.clone()), PointerButton::Left),
            [want.clone(), Action::Redraw],
            "{target:?}"
        );
        s.ai.apply(&want);
    }
    assert_eq!(s.ai.provider, 1);
    assert!(s.ai.include_document);
    s.ai.key(&DialogKey::Char('m'));
    assert_eq!(s.ai.model, "m");
    assert!(!s.ai.apply(&Action::AiSaveSettings), "Save is the host's");
    // Closing discards the edits, which only the host can restore.
    assert!(
        !s.ai.apply(&Action::AiCancelSettings),
        "Cancel is the host's"
    );
    assert!(
        !s.ai.apply(&Action::AiToggleSettings),
        "closing is the host's"
    );
}

/// The Display panel marks the active viewport's mode (or with All the shared one),
/// and each control returns the action that changes the host's panes.
#[test]
fn display_panel_controls_return_actions() {
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    s.dock_tab = DockTab::Display;
    s.display = DisplayPanel {
        all: false,
        modes: vec!["Wireframe".into(), "Shaded".into()],
        viewports: vec![
            ("Top".into(), "Wireframe".into()),
            ("Perspective".into(), "Shaded".into()),
        ],
        active: 1,
    };
    assert_eq!(s.display.current_mode(), Some("Shaded"));
    let t = texts(&lay(&mut c, &s));
    for want in [
        "Apply to",
        "Display mode",
        "Viewports",
        "Active",
        "All",
        "Wireframe",
        "Shaded",
        "Top \u{2014} Wireframe",
        "Perspective \u{2014} Shaded",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    let f = c.frame().clone();
    let r = |t: Target| f.rect_of(&t).expect("drawn");
    // Boxes stack top-down: scope above modes above viewports.
    let scope = r(Target::DisplayScope(false));
    let wire = r(Target::DisplayMode("Wireframe".into()));
    let top = r(Target::DisplayViewport(0));
    assert!(
        scope[1] > wire[3] && wire[1] > top[3],
        "{scope:?} {wire:?} {top:?}"
    );
    assert_eq!(
        r(Target::DisplayScope(true))[1],
        scope[1],
        "Active | All share a row"
    );
    assert_eq!(
        click(&mut c, scope, PointerButton::Left),
        [Action::SetDisplayScope(false), Action::Redraw]
    );
    assert_eq!(
        click(&mut c, r(Target::DisplayScope(true)), PointerButton::Left),
        [Action::SetDisplayScope(true), Action::Redraw]
    );
    assert_eq!(
        click(&mut c, wire, PointerButton::Left),
        [Action::SetDisplayMode("Wireframe".into()), Action::Redraw]
    );
    assert_eq!(
        click(&mut c, top, PointerButton::Left),
        [Action::ActivateViewport(0), Action::Redraw]
    );
    assert_eq!(
        click(&mut c, top, PointerButton::Right),
        [Action::Consumed],
        "only a left click acts"
    );
    // All: a shared mode is marked; differing modes mark none.
    s.display.all = true;
    assert_eq!(s.display.current_mode(), None);
    s.display.viewports[0].1 = "Shaded".into();
    assert_eq!(s.display.current_mode(), Some("Shaded"));
}

#[test]
fn the_brand_mark_leads_the_menu_bar_once_loaded() {
    use narwhal_host_chrome::BRAND_ICON;
    let mut c = Chrome::new(&registry()).unwrap();
    let st = state();
    lay(&mut c, &st);
    let file0 = c.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    c.mark_icon_ready(BRAND_ICON);
    let ops = lay(&mut c, &st);
    let id = c.icon_ids()[BRAND_ICON];
    let r = ops
        .iter()
        .find_map(|o| match o {
            PaintOp::Image { image, rect, .. } if *image == id => Some(*rect),
            _ => None,
        })
        .expect("the brand mark is drawn");
    let s = st.scale;
    // MEASURED today's app: 16 px at x 6, centred in the bar; the menus move 20 px.
    assert_eq!(
        (r[0] as f64, (r[2] - r[0]) as f64),
        ((6.0 * s).round(), (16.0 * s).round())
    );
    let file1 = c.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    assert_eq!(file1[0] - file0[0], 20.0 * s);
}

#[test]
fn icons_are_drawn_only_once_registered() {
    let mut c = Chrome::new(&registry()).unwrap();
    let images = |ops: &[PaintOp]| {
        ops.iter()
            .filter(|o| matches!(o, PaintOp::Image { .. }))
            .count()
    };
    assert_eq!(images(&lay(&mut c, &standard())), 0);
    assert!(c.icon_ids().contains_key("narwhal-cancel.png"));
    assert!(c.icon_ids().contains_key("generated-panel-layers.png"));
    c.mark_icon_ready("narwhal-cancel.png");
    let ops = lay(&mut c, &standard());
    let id = c.icon_ids()["narwhal-cancel.png"];
    let drawn: Vec<_> = ops
        .iter()
        .filter_map(|o| match o {
            PaintOp::Image { image, rect, .. } => Some((*image, *rect)),
            _ => None,
        })
        .collect();
    // 24 px icon centred in the 35 px Cancel cell ([7, 651, 42, 686]): pad 5.5 -> rounded.
    assert_eq!(drawn, [(id, [13.0, 657.0, 37.0, 681.0])]);
}

/// The Bug Report panel: each control returns its action; typed keys edit the text only
/// while it has the focus; unavailable checks say they are not implemented.
#[test]
fn report_panel_controls_and_typing() {
    use narwhal_host_chrome::panels::dialog::DialogKey;
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    s.dock_tab = DockTab::BugReport;
    s.report.available = [false, true, false, true, false];
    let t = texts(&lay(&mut c, &s));
    for want in [
        "Bug Report",
        "Bug",
        "Describe the problem...",
        "Include session log",
        "Include current file",
        "Include screenshot (not yet)",
        "Submit report",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    // The subheading reads "Bug Report" too (MEASURED today), besides the tab and the
    // panel title.
    assert_eq!(t.iter().filter(|x| *x == "Bug Report").count(), 3, "{t:?}");
    // MEASURED today's notice, with no result line yet, wrapped in its box.
    let first = t
        .iter()
        .position(|x| x.starts_with("Saved locally."))
        .expect("notice");
    let notice = narwhal_host_chrome::panels::report::NOTICE;
    let mut joined = String::new();
    for line in &t[first..] {
        if joined.len() >= notice.len() {
            break;
        }
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(line);
    }
    assert_eq!(
        joined,
        "Saved locally. Review on GitHub before submitting. Attachments are not uploaded."
    );
    // An unavailable check says so in a label that fits inside the panel (today's
    // labels never run past its edge).
    {
        let ops = lay(&mut c, &s);
        let f = c.frame().clone();
        for k in [0usize, 4] {
            let row = f.rect_of(&Target::ReportCheck(k)).expect("check drawn");
            let (x, size, color, text) = ops
                .iter()
                .find_map(|o| match o {
                    PaintOp::Text {
                        x,
                        size,
                        color,
                        text,
                        ..
                    } if text.starts_with(narwhal_host_chrome::panels::report::CHECKS[k]) => {
                        Some((*x as f64, *size as f64, *color, text.clone()))
                    }
                    _ => None,
                })
                .expect("label drawn");
            let grey = narwhal_ui_core::theme::token_rgb(s.theme, "TEXT_DISABLED").unwrap();
            assert_eq!(
                [color[0], color[1], color[2]].map(|v| (v * 255.0).round() as u8),
                grey,
                "{text} greyed"
            );
            // Here the short note fits the screenshot's label but not the usage one,
            // which is then greyed alone rather than cut off.
            assert_eq!(text.contains("(not yet)"), k == 0, "{text}");
            assert!(x + measure(&text, size) <= row[2] + 1e-6, "{text} fits");
        }
    }
    // MEASURED bugreport.ReportState: the screenshot starts ticked, the rest not.
    assert_eq!(
        narwhal_host_chrome::panels::report::ReportPanel::default().checks,
        [true, false, false, false, false]
    );
    let f = c.frame().clone();
    let r = |t: Target| f.rect_of(&t).expect("drawn");
    for (target, want) in [
        (Target::ReportCategory, Action::ToggleDropdown),
        (Target::ReportText, Action::ReportFocus(true)),
        (Target::ReportCheck(3), Action::ReportToggle(3)),
        (Target::ReportSubmit, Action::ReportSubmit),
    ] {
        assert_eq!(
            click(&mut c, r(target.clone()), PointerButton::Left),
            [want, Action::Redraw],
            "{target:?}"
        );
    }
    // Keys: ignored until focused, then typed; Esc gives the keyboard back.
    assert!(!s.report.key(&DialogKey::Char('x')));
    s.report.focused = true;
    for k in [
        DialogKey::Char('a'),
        DialogKey::Char('b'),
        DialogKey::Backspace,
        DialogKey::Enter,
        DialogKey::Char('c'),
    ] {
        assert!(s.report.key(&k));
    }
    assert_eq!(s.report.text, "a\nc");
    // The caret: Left/Right, Home/End, Up/Down keep the column, Delete, insert at it.
    s.report.text = "abc\nde".into();
    s.report.caret = 5; // after "d"
    s.report.key(&DialogKey::Up);
    assert_eq!(s.report.caret, 1, "same column on the line above");
    s.report.key(&DialogKey::End);
    assert_eq!(s.report.caret, 3);
    s.report.key(&DialogKey::Down);
    assert_eq!(s.report.caret, 6, "clamped to the shorter line");
    s.report.key(&DialogKey::Home);
    assert_eq!(s.report.caret, 4);
    s.report.key(&DialogKey::Char('X'));
    assert_eq!(s.report.text, "abc\nXde");
    s.report.key(&DialogKey::Left);
    s.report.key(&DialogKey::Left);
    s.report.key(&DialogKey::Delete);
    assert_eq!(s.report.text, "abcXde");
    s.report.key(&DialogKey::Right);
    s.report.key(&DialogKey::Backspace);
    assert_eq!(s.report.text, "abcde");
    s.report.insert("12");
    assert_eq!(s.report.text, "abc12de");
    let t = texts(&lay(&mut c, &s));
    // The caret is a drawn bar (P-F5): the text itself is unchanged.
    assert!(t.contains(&"abc12de".to_string()), "{t:?}");
    // A caret above the rows that fit scrolls its line into view.
    s.report.text = (0..60)
        .map(|k| format!("row{k}"))
        .collect::<Vec<_>>()
        .join("\n");
    s.report.caret = 0;
    let t = texts(&lay(&mut c, &s));
    assert!(
        t.contains(&"row0".to_string()),
        "caret row scrolled into view: {t:?}"
    );
    s.report.text = "a\nc".into();
    s.report.caret = 3;
    s.report.category = 3;
    let t = texts(&lay(&mut c, &s));
    assert!(t.contains(&"Missing feature".to_string()), "{t:?}");
    assert!(t.contains(&"c".to_string()), "the last line drawn: {t:?}");
    assert!(s.report.key(&DialogKey::Escape));
    assert!(!s.report.focused);
    s.report.text = "x".repeat(narwhal_host_chrome::panels::report::MAX_CHARS);
    s.report.focused = true;
    s.report.key(&DialogKey::Char('y'));
    assert_eq!(
        s.report.text.len(),
        narwhal_host_chrome::panels::report::MAX_CHARS
    );
    assert!(s.report.status.contains("limited"));
}

/// The Library panel: tiles for the filtered assets; the filter cycles All -> each
/// category -> All; clicks return the insert / add actions.
#[test]
fn library_panel_lists_and_acts() {
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    s.dock_tab = DockTab::Library;
    let asset = |id: &str, name: &str, cat: &str| LibraryAsset {
        id: id.into(),
        name: name.into(),
        category_id: cat.into(),
        source_file: format!("/lib/{id}.3dm"),
        thumbnail: format!("/lib/{id}.png"),
        image: (id == "a1").then_some(4000),
    };
    s.library = LibraryPanel {
        categories: vec![
            ("uncategorized".into(), "Uncategorized".into()),
            ("c1".into(), "Fixtures".into()),
        ],
        category: None,
        assets: vec![
            asset("a1", "Bolt", "c1"),
            asset("a2", "Plate", "uncategorized"),
        ],
        ..Default::default()
    };
    let ops = lay(&mut c, &s);
    let images: Vec<u32> = ops
        .iter()
        .filter_map(|o| match o {
            PaintOp::Image { image, .. } => Some(*image),
            _ => None,
        })
        .collect();
    assert!(
        images.contains(&4000),
        "the registered thumbnail is drawn: {images:?}"
    );
    let t = texts(&ops);
    for want in [
        "All assets",
        "+",
        "Search your library\u{2026}",
        "Bolt",
        "Plate",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    let f = c.frame().clone();
    let r = |t: Target| f.rect_of(&t).expect("drawn");
    assert_eq!(
        click(
            &mut c,
            r(Target::LibraryAsset("a1".into())),
            PointerButton::Left
        ),
        [Action::LibraryInsert("a1".into()), Action::Redraw]
    );
    use narwhal_host_chrome::panels::library::LibMenu;
    assert_eq!(
        click(&mut c, r(Target::LibraryAdd), PointerButton::Left),
        [Action::LibraryMenu(LibMenu::Add), Action::Redraw]
    );
    assert_eq!(
        click(&mut c, r(Target::LibraryManage), PointerButton::Left),
        [Action::LibraryMenu(LibMenu::Manage), Action::Redraw]
    );
    assert_eq!(
        click(
            &mut c,
            r(Target::LibraryAsset("a1".into())),
            PointerButton::Right
        ),
        [
            Action::LibraryMenu(LibMenu::Asset("a1".into())),
            Action::Redraw
        ]
    );
    // The open menu draws as the dock dropdown with the Python app's rows.
    s.library.menu = Some(LibMenu::Asset("a1".into()));
    s.dropdown_open = true;
    let t = texts(&lay(&mut c, &s));
    for want in [
        "Insert into model",
        "Rename asset\u{2026}",
        "Move to category\u{2026}",
        "Refresh preview",
        "Remove from Library\u{2026}",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    s.library.menu = None;
    s.dropdown_open = false;
    assert_eq!(
        click(&mut c, r(Target::LibraryCategory), PointerButton::Left),
        [Action::ToggleDropdown, Action::Redraw]
    );
    s.library.next_category();
    s.library.next_category();
    assert_eq!(s.library.category_id(), Some("c1"));
    let t = texts(&lay(&mut c, &s));
    assert!(t.contains(&"Fixtures".to_string()), "{t:?}");
    assert!(
        t.contains(&"Bolt".to_string()) && !t.contains(&"Plate".to_string()),
        "{t:?}"
    );
    s.library.next_category();
    assert_eq!(s.library.category, None, "back to All");
    // Search: the box takes the keyboard; typing changes the query.
    use narwhal_host_chrome::panels::dialog::DialogKey;
    assert_eq!(
        click(&mut c, r(Target::LibrarySearch), PointerButton::Left),
        [Action::LibrarySearchFocus(true), Action::Redraw]
    );
    assert_eq!(
        s.library.search_key(&DialogKey::Char('b')),
        None,
        "not focused"
    );
    s.library.search_focused = true;
    assert_eq!(s.library.search_key(&DialogKey::Char('b')), Some(true));
    assert_eq!(s.library.search_key(&DialogKey::Left), Some(false));
    let t = texts(&lay(&mut c, &s));
    assert!(t.contains(&"b".to_string()), "{t:?}");
    assert_eq!(s.library.search_key(&DialogKey::Enter), Some(false));
    assert!(!s.library.search_focused);
}

#[test]
fn layer_tree_depth_indents_painted_name_without_changing_action_id() {
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    let x_of = |ops: &[PaintOp]| {
        ops.iter()
            .find_map(|op| match op {
                PaintOp::Text { text, x, .. } if text == "Layer 01" => Some(*x),
                _ => None,
            })
            .unwrap()
    };
    let root_x = x_of(&lay(&mut c, &s));
    s.layers[1].depth = 2;
    let child_x = x_of(&lay(&mut c, &s));
    assert_eq!(child_x - root_x, 24.0);
    let r = c
        .frame()
        .rect_of(&Target::LayerCell {
            id: 7,
            column: narwhal_ui_core::layers_panel::COL_CURRENT,
        })
        .unwrap();
    let actions = click(&mut c, r, PointerButton::Left);
    assert!(actions.contains(&Action::SetCurrentLayer(7)));
}

/// P-C2 / P-E6: a long Layers list and a large Library catalog scroll with the
/// wheel over the panel, so the last row / tile becomes reachable and clickable;
/// the wheel over chrome is taken (no viewport zoom), over the viewport it is not.
#[test]
fn layers_and_library_scroll_with_the_wheel() {
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    s.layers = (0..100)
        .map(|i| LayerRow {
            depth: 0,
            id: 1000 + i,
            name: format!("Layer {i:03}"),
            color: [0, 0, 0],
            visible: true,
            locked: false,
        })
        .collect();
    lay(&mut c, &s);
    let last = Target::LayerCell {
        id: 1099,
        column: 0,
    };
    assert!(
        c.frame().rect_of(&last).is_none(),
        "100 layers do not all fit"
    );
    let first = c
        .frame()
        .rect_of(&Target::LayerCell {
            id: 1000,
            column: 0,
        })
        .unwrap();
    let (x, y) = centre(first);
    // Over the viewport the wheel is not the chrome's.
    let v = c.frame().regions.viewport;
    let (vx, vy) = centre(v);
    assert!(!c.wheel(vx, vy, -1.0, &mut s));
    assert_eq!(s.layers_scroll, 0);
    for _ in 0..60 {
        assert!(c.wheel(x, y, -1.0, &mut s), "the panel takes the wheel");
        lay(&mut c, &s);
    }
    let r = c
        .frame()
        .rect_of(&last)
        .expect("the last layer is reachable");
    assert!(c
        .frame()
        .rect_of(&Target::LayerCell {
            id: 1000,
            column: 0
        })
        .is_none());
    let acts = click(&mut c, r, PointerButton::Left);
    assert!(
        format!("{acts:?}").contains("1099"),
        "the scrolled row maps to its own layer id: {acts:?}"
    );
    // Clamped: further turns do not scroll past the end; up returns to the top.
    let at_end = s.layers_scroll;
    c.wheel(x, y, -5.0, &mut s);
    assert_eq!(s.layers_scroll, at_end);
    for _ in 0..60 {
        c.wheel(x, y, 1.0, &mut s);
        lay(&mut c, &s);
    }
    assert_eq!(s.layers_scroll, 0);
    assert!(c
        .frame()
        .rect_of(&Target::LayerCell {
            id: 1000,
            column: 0
        })
        .is_some());

    // Library: 40 assets, the last one only reachable by scrolling.
    s.dock_tab = DockTab::Library;
    s.library = LibraryPanel {
        categories: vec![("c1".into(), "Fixtures".into())],
        assets: (0..40)
            .map(|i| LibraryAsset {
                id: format!("a{i}"),
                name: format!("Part {i}"),
                category_id: "c1".into(),
                source_file: String::new(),
                thumbnail: String::new(),
                image: None,
            })
            .collect(),
        ..Default::default()
    };
    lay(&mut c, &s);
    let last = Target::LibraryAsset("a39".into());
    assert!(c.frame().rect_of(&last).is_none());
    let tile = c
        .frame()
        .rect_of(&Target::LibraryAsset("a0".into()))
        .unwrap();
    let (x, y) = centre(tile);
    // Today's step is 65 px a notch (ui_core library_panel WHEEL_STEP_PX).
    for _ in 0..60 {
        assert!(c.wheel(x, y, -1.0, &mut s));
        lay(&mut c, &s);
    }
    let r = c
        .frame()
        .rect_of(&last)
        .expect("the last asset is reachable");
    assert_eq!(
        click(&mut c, r, PointerButton::Left),
        vec![Action::LibraryInsert("a39".into()), Action::Redraw]
    );
}

/// P-E6: a hovered tile's tooltip (name, category, hint) is drawn inside the panel,
/// below-right of the pointer, and a drag draws the asset's thumbnail as a ghost
/// up-right of the pointer -- over the viewport too.
#[test]
fn library_tooltip_and_drag_ghost_draw() {
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    s.dock_tab = DockTab::Library;
    s.library = LibraryPanel {
        categories: vec![("c1".into(), "Fixtures".into())],
        assets: vec![LibraryAsset {
            id: "a1".into(),
            name: "Hex bolt M6 with a long name".into(),
            category_id: "c1".into(),
            source_file: "/lib/a1.3dm".into(),
            thumbnail: "/lib/a1.png".into(),
            image: Some(4000),
        }],
        ..Default::default()
    };
    let ops = lay(&mut c, &s);
    let hint = "Click or drag to insert".to_string();
    assert!(!texts(&ops).contains(&hint), "no tooltip before the delay");
    let tile = c
        .frame()
        .rect_of(&Target::LibraryAsset("a1".into()))
        .unwrap();
    let at = [(tile[0] + tile[2]) / 2.0, (tile[1] + tile[3]) / 2.0];
    s.library.tooltip = Some(("a1".into(), at));
    let ops = lay(&mut c, &s);
    let t = texts(&ops);
    for want in [
        "Hex bolt M6 with a long name",
        "Fixtures",
        "Click or drag to insert",
    ] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    let right = Chrome::regions(W, H, 1.0).right;
    let hint_at = ops.iter().find_map(|o| match o {
        PaintOp::Text { text, x, y, .. } if *text == hint => Some((*x as f64, *y as f64)),
        _ => None,
    });
    let (hx, hy) = hint_at.expect("hint drawn");
    assert!(hx >= right[0] && hx <= right[2], "inside the panel: {hx}");
    assert!(hy < at[1], "below the pointer: {hy} vs {}", at[1]);
    // The ghost: the thumbnail, 76 px, 12 px up-right of a pointer over the viewport.
    s.library.tooltip = None;
    let vp = Chrome::regions(W, H, 1.0).viewport;
    let p = [(vp[0] + vp[2]) / 2.0, (vp[1] + vp[3]) / 2.0];
    s.library.ghost = Some(("a1".into(), p));
    let ops = lay(&mut c, &s);
    let ghost = ops.iter().find_map(|o| match o {
        PaintOp::Image {
            image: 4000, rect, ..
        } if (rect[0] as f64 - (p[0] + 12.0)).abs() < 1.0 => Some(*rect),
        _ => None,
    });
    let g = ghost.expect("the ghost thumbnail at the pointer");
    assert!(((g[2] - g[0]) as f64 - 76.0).abs() < 1.0, "{g:?}");
}

/// Today's dropdown rows (menus_click / menu_hover pairs): unbuilt rows are greyed
/// WITHOUT the "(Not implemented)" text, Window-keymap shortcuts are drawn right-aligned,
/// popups are never greyed, and File's list reads "Recent Files".
#[test]
fn dropdown_rows_draw_like_today() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = state();
    lay(&mut c, &s);
    let f0 = c.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    click(&mut c, f0, PointerButton::Left);
    let t = texts(&lay(&mut c, &s));
    assert!(t.contains(&"Revert".to_string()), "{t:?}");
    assert!(!t.iter().any(|x| x.contains("(Not implemented)")), "{t:?}");
    for k in ["Ctrl N", "Ctrl O", "Ctrl S", "Ctrl P", "Ctrl Q"] {
        assert!(t.contains(&k.to_string()), "{k}: {t:?}");
    }
    assert!(t.contains(&RECENT_FILES_LABEL.to_string()), "{t:?}");
    // The shortcut is right-aligned MENU_ACCEL_RIGHT in from the panel's right edge.
    let panel = c.frame().rect_of(&Target::MenuPanel).unwrap();
    let new_row = c.frame().rect_of(&Target::MenuRow(vec![0, 0])).unwrap();
    assert_eq!(new_row[2], panel[2] - 1.0);
    // Every submenu is enabled, even one whose rows are all unbuilt.
    fn subs(rows: &[MenuRow], out: &mut Vec<bool>) {
        for r in rows {
            if let MenuRow::Submenu { rows, enabled, .. } = r {
                out.push(*enabled);
                subs(rows, out);
            }
        }
    }
    let mut en = Vec::new();
    for (_, rows) in c.menus() {
        subs(rows, &mut en);
    }
    assert!(en.len() > 20 && en.iter().all(|e| *e));
}

/// An open menu is modal: the pointer over the tool panel hovers nothing (no tooltip),
/// and leaving the rows clears their highlight.
#[test]
fn open_menu_hovers_nothing_outside_it() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = state();
    lay(&mut c, &s);
    let f0 = c.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    click(&mut c, f0, PointerButton::Left);
    lay(&mut c, &s);
    let (x, y) = centre(c.frame().rect_of(&Target::MenuRow(vec![0, 0])).unwrap());
    c.event(Input::PointerMove { x, y });
    assert_eq!(c.hover(), Some(&Target::MenuRow(vec![0, 0])));
    let tool = c
        .frame()
        .hits
        .iter()
        .filter(|(_, t)| matches!(t, Target::Tool(_)))
        .map(|(r, _)| *r)
        .min_by(|a, b| a[1].total_cmp(&b[1]))
        .unwrap();
    let panel = c.frame().rect_of(&Target::MenuPanel).unwrap();
    assert!(tool[3] < panel[1], "a tool below the open panel");
    let (x, y) = centre(tool);
    c.event(Input::PointerMove { x, y });
    assert_eq!(c.hover(), None);
}

/// Keyboard navigation (Blender menus): Up highlights the first row (Down the last,
/// MEASURED today keys/menus_open 02), Right opens a
/// submenu with its first row lit, Left closes it, Left/Right at the top switch titles,
/// a row's underlined letter runs it, Enter runs the highlighted row.
#[test]
fn menu_keyboard_navigation() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = state();
    lay(&mut c, &s);
    c.set_recent_files(&[]);
    assert!(
        c.event(Input::MenuKey(MenuKey::Down)).is_empty(),
        "no menu open"
    );
    let f0 = c.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    click(&mut c, f0, PointerButton::Left);
    lay(&mut c, &s);
    c.event(Input::MenuKey(MenuKey::Up));
    assert_eq!(c.hover(), Some(&Target::MenuRow(vec![0, 0])));
    c.event(Input::MenuKey(MenuKey::Up));
    c.event(Input::MenuKey(MenuKey::Up));
    let file = &c.menus()[0].1;
    let last = file.len() - 1;
    assert_eq!(
        c.hover(),
        Some(&Target::MenuRow(vec![0, last - 1])),
        "wraps"
    );
    // Recent Files (second last) is a submenu: Right opens it.
    assert!(matches!(file[last - 1], MenuRow::Submenu { .. }));
    c.event(Input::MenuKey(MenuKey::Right));
    assert_eq!(c.open_menu(), Some(&[0usize, last - 1][..]));
    assert_eq!(c.hover(), Some(&Target::MenuRow(vec![0, last - 1, 0])));
    c.event(Input::MenuKey(MenuKey::Left));
    assert_eq!(c.open_menu(), Some(&[0usize][..]));
    assert_eq!(
        c.event(Input::MenuKey(MenuKey::Right)),
        [Action::Redraw],
        "Right on Recent Files reopens it"
    );
    c.event(Input::MenuKey(MenuKey::Left));
    c.event(Input::MenuKey(MenuKey::Up)); // New... is not a submenu: Right stays on File
    c.event(Input::MenuKey(MenuKey::Down));
    let _ = c.event(Input::MenuKey(MenuKey::Down));
    let lit = c.hover().cloned();
    let a = c.event(Input::MenuKey(MenuKey::Right));
    assert_eq!(
        a,
        [Action::Consumed],
        "Right never steps to Edit (MEASURED run9)"
    );
    assert_eq!(c.open_menu(), Some(&[0usize][..]));
    assert_eq!(c.hover().cloned(), lit);
    // "v" is Save Small's letter (Sa_v_e Small): unbuilt, so it explains itself.
    let a = c.event(Input::MenuKey(MenuKey::Letter('V')));
    assert!(
        matches!(
            &a[..],
            [
                Action::MenuNotImplemented(_),
                Action::MenuClosed,
                Action::Redraw
            ]
        ),
        "{a:?}"
    );
    assert_eq!(c.open_menu(), None);
    // Enter runs the highlighted row.
    let f0 = c.frame().rect_of(&Target::MenuTitle(0)).unwrap();
    click(&mut c, f0, PointerButton::Left);
    c.event(Input::MenuKey(MenuKey::Up));
    assert_eq!(
        c.event(Input::MenuKey(MenuKey::Enter)),
        [
            Action::RunCommand("new".into()),
            Action::MenuClosed,
            Action::Redraw
        ]
    );
}

/// MEASURED today (QA run6 keys/menus_open 02-06): in Edit two Downs light History,
/// Right opens its submenu on its first row, and Esc closes the menu leaving the Edit
/// title under the pointer lit.
#[test]
fn edit_menu_two_downs_light_history_and_esc_keeps_the_title_lit() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = state();
    lay(&mut c, &s);
    let edit = c
        .menus()
        .iter()
        .position(|(t, _)| t == "Edit")
        .expect("an Edit menu");
    let r = c.frame().rect_of(&Target::MenuTitle(edit)).unwrap();
    let (x, y) = centre(r);
    c.event(Input::PointerMove { x, y });
    click(&mut c, r, PointerButton::Left);
    lay(&mut c, &s);
    c.event(Input::MenuKey(MenuKey::Down));
    c.event(Input::MenuKey(MenuKey::Down));
    let rows = &c.menus()[edit].1;
    assert!(
        matches!(&rows[0], MenuRow::Submenu { label, .. } if label == "History"),
        "{:?}",
        rows[0]
    );
    assert_eq!(c.hover(), Some(&Target::MenuRow(vec![edit, 0])));
    c.event(Input::MenuKey(MenuKey::Right));
    assert_eq!(c.open_menu(), Some(&[edit, 0][..]));
    c.event(Input::Escape);
    assert_eq!(c.open_menu(), None);
    assert_eq!(
        c.hover(),
        Some(&Target::MenuTitle(edit)),
        "the title stays lit"
    );
}

/// MEASURED ui.py `_draw_pane_title`: the viewport corner button draws today's PNG
/// icons, so the chrome registers both with the painter.
#[test]
fn viewport_corner_icons_are_registered() {
    let c = Chrome::new(&registry()).unwrap();
    for name in VIEWPORT_CORNER_ICONS {
        assert!(c.icon_ids().contains_key(name), "{name}");
    }
}

/// MEASURED today at 1920 x 1200 (scale 1): left panel 124 px and status bar 35 px.
/// The right region is 280; its drawn card is 278 (the first 2 px are app background),
/// held by pixels.rs `right_band_card_starts_where_today_draws_it`.
#[test]
fn regions_match_today_at_1920() {
    let r = Chrome::regions(1920, 1200, 1.0);
    assert_eq!(r.left[2] - r.left[0], 124.0);
    assert_eq!(r.right[2] - r.right[0], 280.0);
    assert_eq!(r.status[3] - r.status[1], 35.0);
}

/// MEASURED today's tooltip draws "◢ opens the ... toolbar" with Blender's font; the
/// bundled Inter has no U+25E2 (it drew a missing-glyph box), so the mark is drawn
/// as a triangle and the text never carries the glyph.
#[test]
fn tooltip_flyout_mark_is_drawn_not_a_missing_glyph() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = state();
    lay(&mut c, &s);
    let mut seen = false;
    for i in 0..80 {
        let Some(r) = c.frame().rect_of(&Target::Tool(i)) else {
            continue;
        };
        let (x, y) = centre(r);
        c.event(Input::PointerMove { x, y });
        let t = texts(&lay(&mut c, &s));
        assert!(t.iter().all(|x| !x.contains(FLYOUT_MARK)), "{t:?}");
        seen |= t.iter().any(|x| x.starts_with(" opens the "));
    }
    assert!(seen, "the input must hover a button with a flyout link");
}

/// MEASURED today (layers_ops 02, light theme): the in-place rename is a white field
/// with the selected name on #B2D1FF and the caret after it.
#[test]
fn layer_rename_field_is_white_with_todays_selection_and_caret() {
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    s.dock_tab = DockTab::Layers;
    s.layer_edit = Some(LayerEdit {
        row: 7,
        text: "Layer 01".into(),
        all_selected: true,
        ..Default::default()
    });
    let ops = lay(&mut c, &s);
    let fill = |rgb: [f32; 3]| {
        ops.iter().any(|o| {
            matches!(o, PaintOp::Rect { color, .. }
                if (0..3).all(|k| (color[k] - rgb[k]).abs() < 0.003))
        })
    };
    assert!(
        fill([0xB2 as f32 / 255.0, 0xD1 as f32 / 255.0, 1.0]),
        "selection blue"
    );
    assert!(
        texts(&ops).contains(&"Layer 01|".to_string()),
        "caret after the selection"
    );
}

/// MEASURED run7 (realenv 02, buttons_nav 01/02, clicks_multi 10): today's tooltip
/// goes with a press on its button (left or right) and does not come back while the
/// pointer stays there; moving onto another button shows that one's tip.
#[test]
fn a_press_hides_the_toolbar_tooltip_until_another_button() {
    let mut c = Chrome::new(&registry()).unwrap();
    let s = state();
    lay(&mut c, &s);
    let tools: Vec<_> = (0..80)
        .filter_map(|i| c.frame().rect_of(&Target::Tool(i)).map(centre))
        .take(2)
        .collect();
    let base = texts(&lay(&mut c, &s)).len();
    let (x, y) = tools[0];
    c.event(Input::PointerMove { x, y });
    let hovering = texts(&lay(&mut c, &s)).len();
    assert!(hovering > base, "the tip shows on hover");
    for button in [PointerButton::Right, PointerButton::Left] {
        c.event(Input::PointerMove { x, y });
        c.event(Input::PointerDown { x, y, button });
        c.event(Input::PointerMove { x: x + 1.0, y });
        let after = texts(&lay(&mut c, &s));
        assert!(
            after.len() < hovering,
            "{button:?}: tip gone after press: {after:?}"
        );
    }
    let (x2, y2) = tools[1];
    c.event(Input::PointerMove { x: x2, y: y2 });
    assert!(
        texts(&lay(&mut c, &s)).len() > base,
        "another button's tip shows"
    );
}

/// #1815: toolbar labels off -- no category name under any icon; hovering a category
/// button shows its name in a tooltip just under the button, and nowhere else.
#[test]
fn toolbar_labels_off_show_the_category_name_only_on_hover() {
    let mut c = Chrome::new(&registry()).unwrap();
    let on = standard();
    let t = texts(&lay(&mut c, &on));
    assert!(t.iter().any(|x| x == "CPlanes"), "labels on: {t:?}");
    let off = ChromeState {
        toolbar_labels: false,
        ..standard()
    };
    let t = texts(&lay(&mut c, &off));
    // ("Standard" is also the tool panel's header.)
    assert!(!t.iter().any(|x| x == "CPlanes"), "{t:?}");
    let cell = c
        .frame()
        .rect_of(&Target::Category("CPlanes".into()))
        .unwrap();
    let (x, y) = centre(cell);
    c.event(Input::PointerMove { x, y });
    let ops = lay(&mut c, &off);
    let tips: Vec<_> = ops
        .iter()
        .filter_map(|o| match o {
            PaintOp::Text { text, y, .. } if text == "CPlanes" => Some(*y),
            _ => None,
        })
        .collect();
    assert_eq!(tips.len(), 1, "one name, the hovered one");
    assert!(
        (tips[0] as f64) < cell[1],
        "the tooltip sits under the button"
    );
    // With labels on, hover adds no second copy.
    let ops = lay(&mut c, &on);
    let n = texts(&ops).iter().filter(|x| *x == "CPlanes").count();
    assert_eq!(n, 1);
}

/// #1815: the compact layout preset -- a shorter strip of narrower, icon-only buttons;
/// the viewports gain exactly the height the strip gives up; the side bands follow.
#[test]
fn the_compact_layout_frees_viewport_height() {
    for s in [1.0, 1.3] {
        let std = ChromeState {
            scale: s,
            ..standard()
        };
        let compact = ChromeState {
            compact: true,
            ..std.clone()
        };
        let a = Chrome::regions_state(W, H, &std);
        let b = Chrome::regions_state(W, H, &compact);
        let strip = |r: &Regions| r.category[3] - r.category[1];
        assert!((strip(&a) - 78.0 * s).abs() < 1e-9);
        assert!((strip(&b) - 44.0 * s).abs() < 1e-9);
        let gained = b.viewport[3] - a.viewport[3];
        assert!(
            (gained - 34.0 * s).abs() <= 1.0,
            "scale {s}: viewport gained {gained}"
        );
        assert_eq!(b.left[3], b.viewport[3]);
        assert_eq!(b.right[3], b.viewport[3]);
        assert_eq!(a, Chrome::regions(W, H, s), "standard is unchanged");
    }
    let mut c = Chrome::new(&registry()).unwrap();
    let compact = ChromeState {
        compact: true,
        ..state()
    };
    let t = texts(&lay(&mut c, &compact));
    assert!(!t.iter().any(|x| x == "CPlanes"), "icon only: {t:?}");
    let f = c.frame();
    let b = f.rect_of(&Target::Category("Standard".into())).unwrap();
    assert!((b[2] - b[0] - 46.0).abs() < 1e-9, "{b:?}");
    let r = f.regions;
    assert!(b[1] >= r.category[1] && b[3] <= r.category[3]);
}

/// The Properties panel scrolls: at 800 px a long object (many geometry rows and a
/// details list) runs past the panel, the wheel brings the last row into reach with a
/// scrollbar thumb, a scrolled row still clicks as its own field, and a new selection
/// starts back at the top.
#[test]
fn properties_panel_scrolls_at_800px() {
    const H8: u32 = 800;
    let lay8 = |c: &mut Chrome, s: &ChromeState| {
        let mut l = DrawList::new(W, H8, 1).unwrap();
        c.layout(W, H8, s, &mut measure, &mut l).unwrap();
        decode_v4(&l.finish().unwrap()).unwrap().ops
    };
    let mut c = Chrome::new(&registry()).unwrap();
    let mut s = state();
    s.dock_tab = DockTab::Properties;
    s.selection = vec![SelectedObject {
        name: "Clip".into(),
        type_name: "clipping plane".into(),
        layer: "Layer 01".into(),
        geometry: (0..30)
            .map(|i| (format!("Row {i:02}"), format!("v{i}")))
            .collect(),
        ..Default::default()
    }];
    s.properties_details = (0..30)
        .map(|i| (format!("Detail {i:02}"), "x".into()))
        .collect();
    let ops = lay8(&mut c, &s);
    let t = texts(&ops);
    assert!(t.contains(&"Name".to_string()), "the top shows first");
    assert!(
        !t.contains(&"Detail 29".to_string()),
        "the last row is off the bottom"
    );
    let body = c
        .frame()
        .rect_of(&Target::Property(PropField::Name))
        .unwrap();
    let (x, y) = (body[0] + 20.0, H8 as f64 - (body[1] + body[3]) / 2.0);
    let thumb_colour = |ops: &[PaintOp]| {
        let (x0, x1) = ((body[2] - 10.0) as f32, body[2] as f32);
        ops.iter()
            .filter(|o| match o {
                PaintOp::Tris { xy, .. } => {
                    !xy.is_empty() && xy.chunks(2).all(|p| p[0] >= x0 && p[0] <= x1)
                }
                _ => false,
            })
            .count()
    };
    let none_yet = {
        let mut c2 = Chrome::new(&registry()).unwrap();
        let mut s2 = s.clone();
        s2.properties_details.clear();
        s2.selection[0].geometry.clear();
        thumb_colour(&lay8(&mut c2, &s2))
    };
    assert!(
        thumb_colour(&ops) > none_yet,
        "an overflowing panel shows its scrollbar: {none_yet}"
    );
    for _ in 0..40 {
        assert!(c.wheel(x, y, -1.0, &mut s), "the panel takes the wheel");
        lay8(&mut c, &s);
    }
    let ops = lay8(&mut c, &s);
    let t = texts(&ops);
    assert!(
        t.contains(&"Detail 29".to_string()),
        "the last row is reachable: {t:?}"
    );
    // Its text lies inside the window.
    let last_y = ops
        .iter()
        .find_map(|o| match o {
            PaintOp::Text { text, y, .. } if text == "Detail 29" => Some(*y as f64),
            _ => None,
        })
        .unwrap();
    assert!(
        last_y > c.frame().regions.status[3],
        "above the status bar: {last_y}"
    );
    assert!(
        c.frame()
            .rect_of(&Target::Property(PropField::Name))
            .is_none(),
        "scrolled off"
    );
    // A row half scrolled past the top takes no click outside the panel.
    for (r, t) in &c.frame().hits {
        if matches!(t, Target::Property(_) | Target::PropertiesDetails) {
            assert!(
                r[3] <= c.panel_body().unwrap()[3],
                "{t:?} {r:?} stays inside the panel"
            );
        }
    }
    // Whatever the overflow, no row scrolled past the top reaches above the panel.
    for extra in 0..26 {
        let mut s2 = s.clone();
        s2.selection[0].name = format!("Clip {extra}");
        s2.properties_details
            .extend((0..extra).map(|i| (format!("More {i}"), "y".into())));
        s2.scale = 1.0 + extra as f64 * 0.01;
        lay8(&mut c, &s2);
        let top = c.panel_body().expect("the panel is drawn")[3];
        for _ in 0..60 {
            c.wheel(x, y, -1.0, &mut s2);
            lay8(&mut c, &s2);
            for (r, t) in &c.frame().hits {
                if matches!(t, Target::Property(_) | Target::PropertiesDetails) {
                    assert!(r[3] <= top, "{extra}: {t:?} {r:?} stays in the panel");
                }
            }
        }
    }
    // A new long selection starts back at the top.
    s.selection[0].name = "Clip 2".into();
    assert!(
        texts(&lay8(&mut c, &s)).contains(&"Name".to_string()),
        "reset on selection"
    );
    // A short selection shows no scrollbar, and a new selection resets to the top.
    s.selection[0].name = "Other".into();
    s.selection[0].geometry.clear();
    s.properties_details.clear();
    let ops = lay8(&mut c, &s);
    assert!(
        texts(&ops).contains(&"Name".to_string()),
        "a new selection starts at the top"
    );
    assert_eq!(
        thumb_colour(&ops),
        none_yet,
        "no scrollbar without overflow"
    );
    let r = c
        .frame()
        .rect_of(&Target::Property(PropField::Layer))
        .unwrap();
    let (cx, cy) = ((r[0] + r[2]) / 2.0, H8 as f64 - (r[1] + r[3]) / 2.0);
    assert_eq!(
        c.event(Input::PointerDown {
            x: cx,
            y: cy,
            button: PointerButton::Left
        }),
        vec![Action::EditProperty(PropField::Layer)]
    );
}
