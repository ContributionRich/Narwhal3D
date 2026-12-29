// SPDX-License-Identifier: GPL-3.0-or-later
//! Every popup goes through `ui::popup_fit` (or the status bar's upward rule): opened
//! at each window corner, maximized (2560x1348 / 1.3) and at 1280x800, it stays inside.

use super::ctxmenu::{rows, Action, Menu};
use super::App;
use crate::document::Document;
use crate::render::Mode;
use crate::Scene;

fn app(w: u32, h: u32, s: f64) -> App {
    let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
    a.width = w;
    a.enable_chrome().unwrap();
    a.resize(w, h);
    a.hud.follow_interface_scale = false;
    a.hud.chrome_state.scale = s;
    a
}

fn assert_inside(a: &App, what: &str, at: [f64; 2]) {
    let (f, _, _) = a
        .hud
        .choose_layout()
        .unwrap_or_else(|| panic!("{what} opened at {at:?}"));
    let (w, h) = (a.width as f64, a.height as f64);
    assert!(
        f[0] >= 0.0 && f[1] >= 0.0 && f[0] + f[2] <= w && f[1] + f[3] <= h,
        "{what} at {at:?}: {f:?} leaves {w}x{h}"
    );
}

#[test]
fn every_popup_stays_inside_the_window_at_each_corner() {
    for (w, h, s) in [(2560u32, 1348u32, 1.3), (1280, 800, 1.0)] {
        let (fw, fh) = (w as f64, h as f64);
        let corners = [
            [2.0, 2.0],
            [fw - 2.0, 2.0],
            [2.0, fh - 2.0],
            [fw - 2.0, fh - 2.0],
        ];
        let mut a = app(w, h, s);
        for at in corners {
            let check = |a: &mut App, what: &str| {
                assert_inside(a, what, at);
                a.close_popups();
            };
            // The viewport / object / control-point right-click-hold menus.
            for m in [Menu::Viewport, Menu::Object, Menu::ControlPoint] {
                a.cursor = Some((at[0], at[1]));
                a.open_popup(rows(m, Some("Line")));
                check(&mut a, "context menu");
            }
            // The middle-click recent-commands list (12 rows).
            a.cursor = Some((at[0], at[1]));
            a.open_popup(
                (0..12)
                    .map(|k| (format!("Cmd{k}"), Action::Run(format!("Cmd{k}"))))
                    .collect(),
            );
            check(&mut a, "recent commands");
            // The Gumball ball menu.
            a.gumball_menu(at);
            check(&mut a, "gumball ball menu");
            // The Layers row menu.
            a.open_layer_menu(1, at);
            check(&mut a, "layer row menu");
            // Units / Tolerance from the status bar.
            a.status_menu("NARWHAL_MT_status_units", at);
            check(&mut a, "units menu");
            a.status_menu("NARWHAL_MT_status_tolerance", at);
            check(&mut a, "tolerance menu");
            // The "Choose object" menu's placement (app.rs ClickResult::Menu).
            let labels: Vec<String> = (0..8).map(|k| format!("Curve {k}")).collect();
            let p = crate::ui::popup_fit(at, &labels, w, h, s);
            a.hud.choose_popup = Some((p, labels));
            check(&mut a, "choose object menu");
        }
        // The status-pane right-click menus (Gumball and a disabled-row pane).
        let y = fh - a.hud.bands(w, h).status_h / 2.0;
        for id in ["gumball", "gridsnap", "osnap"] {
            let x = (0..w)
                .map(f64::from)
                .find(|&x| a.hud.status_pane_at(x, y, w, h).as_deref() == Some(id));
            let Some(x) = x else { continue };
            a.cursor = Some((x + 3.0, y));
            assert!(a.status_gumball_menu().is_some(), "{id}");
            assert_inside(&a, id, [x, y]);
            a.close_popups();
        }
    }
}

/// The Layers row menu: today's title, 15 LAYER_MENU rows with separators; the
/// every row works (Match Properties asks for the layer to match).
#[test]
fn layer_row_menu_has_todays_rows_and_title() {
    let mut a = app(1280, 800, 1.0);
    a.layer_menu(1, narwhal_ui_core::layer_popup::MenuItem::NewLayer);
    a.open_layer_menu(1, [400.0, 300.0]);
    let (_, rows) = a.hud.choose_popup.clone().unwrap();
    assert_eq!(rows[0], "^Layer");
    let labels: Vec<&str> = rows[1..].iter().map(String::as_str).collect();
    assert_eq!(
        labels,
        [
            "Select Objects",
            "Select Sublayer Objects",
            "Change Object Layer",
            "Copy Objects to Layer",
            "-",
            "New Layer",
            "New Sublayer",
            "Duplicate Layer",
            "Duplicate Layer and Objects",
            "-",
            "One Layer On",
            "Match Properties",
            "-",
            "Delete",
            "Rename"
        ]
    );
    let k = rows.iter().position(|r| r == "Match Properties").unwrap();
    let acts = a.popup_actions.clone().unwrap();
    a.popup_pick(acts, k);
    // Match Properties asks for the layer to match (no row says "not implemented").
    let (_, rows) = a.hud.choose_popup.clone().expect("the layer chooser");
    assert_eq!(rows[0], "^Layer to match");
    let t = a.hud.cmd.transcript().join("\n");
    assert!(!t.contains("not implemented"), "{t}");
}

/// A held right button on a viewport title opens that view's title menu.
#[test]
fn right_hold_on_a_title_opens_the_title_menu() {
    let mut a = app(1280, 800, 1.0);
    let chip = a.hud.view_chrome(0).expect("a titled view").chip;
    let (x, y) = ((chip[0] + chip[2]) / 2.0, (chip[1] + chip[3]) / 2.0);
    a.cursor = Some((x, y));
    a.context_menu();
    assert!(
        a.view_menu.is_some(),
        "the title menu, not the Viewport menu"
    );
}

/// The placement rule itself: downward from the anchor when the popup fits below it,
/// upward (its bottom on the anchor) when it would cross the window's bottom -- not
/// merely clamped against the bottom edge.
#[test]
fn a_popup_near_the_bottom_opens_upward_from_its_anchor() {
    let (w, h) = (1280u32, 800u32);
    let mut a = app(w, h, 1.0);
    let m = rows(Menu::Viewport, Some("Line"));
    let labels: Vec<String> = m.iter().map(|r| r.0.clone()).collect();
    let mh = crate::ui::choose_view_h(&labels, h as f64, 1.0);
    assert!(mh > 120.0, "the Viewport menu is {mh} px tall");
    // Room below: the top sits on the anchor.
    a.cursor = Some((400.0, 100.0));
    a.open_popup(m.clone());
    assert_eq!(a.hud.choose_popup.as_ref().unwrap().0, [400.0, 100.0]);
    a.close_popups();
    // 100 px above the bottom: the bottom sits on the anchor.
    let y = h as f64 - 100.0;
    a.cursor = Some((400.0, y));
    a.open_popup(m);
    let p = a.hud.choose_popup.as_ref().unwrap().0;
    assert_eq!(p, [400.0, y - mh], "upward from {y}");
}

/// Enter on a keyboard-highlighted Layer menu row picks THAT row, though the menu has a
/// header and separators shorter than a row.
#[test]
fn enter_on_a_layer_menu_row_picks_that_row() {
    let mut a = app(1280, 800, 1.0);
    a.layer_menu(1, narwhal_ui_core::layer_popup::MenuItem::NewLayer);
    a.open_layer_menu(1, [400.0, 300.0]);
    let (at, rows) = a.hud.choose_popup.clone().unwrap();
    let k = rows.iter().position(|r| r == "Match Properties").unwrap();
    a.popup_row = Some((k, at));
    a.key(narwhal_ui_core::routing::Key::Ret, 0, "");
    // THAT row: Match Properties, whose pick opens the "Layer to match" chooser.
    let (_, rows) = a.hud.choose_popup.clone().expect("the layer chooser");
    assert_eq!(rows[0], "^Layer to match");
}
