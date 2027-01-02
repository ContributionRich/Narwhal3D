// SPDX-License-Identifier: GPL-3.0-or-later
//! View > Text Size and Icon Size (#179), chosen in the real menu: applied at once,
//! saved, read by the next session, and without effect on the model view's own marks.

use super::tests::mono;
use super::{App, ChromeInput};
use crate::document::Document;
use crate::render::Mode;
use crate::Scene;
use narwhal_host_chrome::content::MenuRow;
use narwhal_host_chrome::{DockTab, PointerButton, Target};

/// A session in a `w` x `h` window that follows the interface scale, with its
/// preferences in `file`.
fn session(file: &std::path::Path, (w, h): (u32, u32)) -> App {
    let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
    a.width = w;
    a.hud.follow_interface_scale = true;
    a.enable_chrome().unwrap();
    a.load_prefs(file.to_path_buf());
    a.resize(w, h);
    a.hud.encode(w, h, &mut mono).unwrap();
    a
}

fn prefs_file(name: &str, text: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("nh-sizes-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("preferences.json");
    std::fs::write(&file, text).unwrap();
    file
}

fn done(file: &std::path::Path) {
    std::fs::remove_dir_all(file.parent().unwrap()).ok();
}

/// Presses the middle of `t` the way the window's pointer route does.
fn press(a: &mut App, t: &Target) {
    a.hud.encode(a.width, a.height, &mut mono).unwrap();
    let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(t);
    let q = q.unwrap_or_else(|| panic!("{t:?} not drawn"));
    a.chrome_input(ChromeInput::PointerDown {
        x: (q[0] + q[2]) / 2.0,
        y: a.height as f64 - (q[1] + q[3]) / 2.0,
        button: PointerButton::Left,
    });
}

/// View > `menu` > `percent`, clicked.
fn choose(a: &mut App, menu: &str, percent: i64) {
    let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
    let view = menus.iter().position(|(t, _)| t == "View").unwrap();
    let row = menus[view].1.iter().position(|r| r.label() == menu);
    let row = row.unwrap_or_else(|| panic!("View has no {menu}"));
    let MenuRow::Submenu { rows, .. } = &menus[view].1[row] else {
        panic!("{menu} is a submenu")
    };
    let label = format!("{percent}%");
    let pick = rows.iter().position(|r| r.label() == label).unwrap();
    press(a, &Target::MenuTitle(view));
    press(a, &Target::MenuRow(vec![view, row]));
    press(a, &Target::MenuRow(vec![view, row, pick]));
    a.hud.encode(a.width, a.height, &mut mono).unwrap();
}

fn sizes(a: &App) -> [f64; 4] {
    let s = &a.hud.chrome_state;
    [s.scale, s.icon_scale(), s.interface_scale(), s.bar_scale()]
}

#[test]
fn text_and_icon_size_apply_at_once_and_are_kept() {
    let file = prefs_file("kept", r#"{"gumball":false}"#);
    let window = (1920, 1048);
    let mut a = session(&file, window);
    assert_eq!(sizes(&a), [1.0; 4]);
    let before = a.scene.area;

    choose(&mut a, "Text Size", 150);
    assert_eq!(sizes(&a), [1.5, 1.0, 1.0, 1.5]);
    let text = a.scene.area;
    assert!(
        text[2] < before[2] && text[3] < before[3],
        "the viewports made room: {before:?} {text:?}"
    );

    choose(&mut a, "Icon Size", 200);
    assert_eq!(sizes(&a), [1.5, 2.0, 1.0, 1.5]);
    assert!(a.scene.area[2] < text[2], "the viewports made room again");

    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["text_size"], 150);
    assert_eq!(saved["icon_size"], 200);
    assert_eq!(saved["gumball"], false, "other keys kept");
    assert!(saved.get("interface_scale").is_none(), "{saved}");

    let b = session(&file, window);
    assert_eq!(sizes(&b), sizes(&a));
    assert_eq!(b.scene.area, a.scene.area);
    let chrome = b.hud.chrome.as_ref().unwrap();
    assert!(chrome.is_checked("__view_text_size:150"));
    assert!(chrome.is_checked("__view_icon_size:200"));
    done(&file);
}

#[test]
fn both_sizes_multiply_with_the_interface_scale() {
    let file = prefs_file("times", "{}");
    let mut a = session(&file, (1920, 1048));
    choose(&mut a, "Text Size", 125);
    choose(&mut a, "Icon Size", 200);
    assert_eq!(sizes(&a), [1.25, 2.0, 1.0, 1.25]);
    // The Interface Scale chosen later keeps the two choices.
    choose(&mut a, "Interface Scale", 110);
    let want = [1.1 * 1.25, 2.2, 1.1, 1.1 * 1.25];
    let got = sizes(&a);
    assert!(
        got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9),
        "{got:?}"
    );
    done(&file);
}

/// A file from before these settings, and one with a value the menu does not offer.
#[test]
fn absent_or_odd_saved_sizes_mean_100_percent() {
    for text in [
        "{}",
        r#"{"text_size":0,"icon_size":-50}"#,
        r#"{"text_size":100000,"icon_size":"big"}"#,
    ] {
        let file = prefs_file("odd", text);
        let a = session(&file, (1920, 1048));
        assert_eq!(sizes(&a), [1.0; 4], "{text}");
        done(&file);
    }
}

/// The sizes never grow past four times the design size, where the menu that sets them
/// would no longer fit a screen.
#[test]
fn the_sizes_stop_at_four_times() {
    let file = prefs_file(
        "most",
        r#"{"interface_scale":250,"text_size":200,"icon_size":200}"#,
    );
    let a = session(&file, (3840, 2096));
    assert_eq!(sizes(&a), [4.0, 4.0, 2.5, 4.0]);
    done(&file);
}

/// The Gumball, the divider's reach and the rotation speed belong to the model view.
#[test]
fn the_model_view_does_not_follow_the_text_size() {
    let file = prefs_file("model", "{}");
    let mut a = session(&file, (1920, 1048));
    let size = |a: &App| {
        let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let per_px = crate::gumball::world_per_pixel(&a.scene.views[0].camera, [0.0; 3]);
        a.gumball_widget_in(0, ([0.0; 3], axes)).unwrap().size / per_px.unwrap()
    };
    let before = size(&a);
    choose(&mut a, "Text Size", 200);
    choose(&mut a, "Icon Size", 200);
    assert!((size(&a) - before).abs() < 1e-6 * before);
    done(&file);
}

/// The dock's edge still follows the pointer with both sizes changed.
#[test]
fn the_dock_edge_drags_by_the_pointers_way() {
    let file = prefs_file("dock", r#"{"text_size":125,"icon_size":200}"#);
    let mut a = session(&file, (1920, 1048));
    a.show_dock(DockTab::Layers);
    a.hud.encode(1920, 1048, &mut mono).unwrap();
    let edge = |a: &App| a.hud.chrome.as_ref().unwrap().frame().regions.right[0];
    let x = edge(&a);
    a.drag_dock_edge(x - 60.0);
    a.hud.encode(1920, 1048, &mut mono).unwrap();
    assert!((edge(&a) - (x - 60.0)).abs() < 1e-6, "{x} {}", edge(&a));
    // Undocked, the panel keeps its width and lies over the viewports.
    let regions = a.hud.chrome.as_ref().unwrap().frame().regions;
    let r = regions.right;
    let width = r[2] - r[0] - a.hud.chrome_state.rail_w();
    a.undock_panel();
    let float = a.hud.chrome_state.dock_float.unwrap();
    assert!((float[2] - width).abs() < 1e-6, "{float:?} {width}");
    let top = 1048.0 - regions.viewport[3] + 24.0 * 1.25;
    assert!((float[1] - top).abs() < 1e-6, "{float:?} {top}");
    done(&file);
}

/// A status bar pane is clicked where it is drawn.
#[test]
fn status_bar_clicks_follow_the_text_size() {
    let file = prefs_file("status", r#"{"text_size":150}"#);
    // Small enough that the bars stay at scale 1 before the text size.
    let (w, h) = (1280, 720);
    let mut a = session(&file, (w, h));
    assert_eq!(a.hud.chrome_state.bar_scale(), 1.5);
    let bytes = a.hud.encode(w, h, &mut mono).unwrap();
    let ops = narwhal_ui_paint_wgpu::decode_v4(&bytes).unwrap().ops;
    let (x, y, size) = ops
        .iter()
        .find_map(|o| match o {
            narwhal_ui_paint_wgpu::PaintOp::Text {
                x, y, size, text, ..
            } if text == "Ortho" => Some((f64::from(*x), f64::from(*y), f64::from(*size))),
            _ => None,
        })
        .expect("Ortho is in the status bar");
    assert!((size - 1.5 * narwhal_host_chrome::metrics::STATUS_FONT).abs() < 1e-4);
    let at = a.hud.status_pane_at(x + 1.0, f64::from(h) - y, w, h);
    assert_eq!(at.as_deref(), Some("ortho"));
    done(&file);
}

/// The axis gizmo keeps its size and stays clear of the view controls above it.
#[test]
fn the_axis_gizmo_stays_under_the_larger_view_controls() {
    let file = prefs_file("gizmo", r#"{"text_size":200}"#);
    let (w, h) = (1920, 1048);
    let mut a = session(&file, (w, h));
    a.hud.view_gizmo_enabled = true;
    a.hud.view_gizmo_all_panes = true;
    a.sync();
    a.hud.encode(w, h, &mut mono).unwrap();
    let pane = a.scene.active;
    let i = a.scene.visible_views().iter().position(|&k| k == pane);
    let controls = a.hud.pane_controls(i.unwrap()).expect("view controls");
    let (_, gizmo) = a.hud.view_gizmos.iter().find(|(k, _)| *k == pane).unwrap();
    let x = (controls.zoom[0] + controls.zoom[2]) / 2.0;
    let bottom = controls.zoom[3];
    for y in [controls.zoom[1] + 1.0, bottom - 1.0] {
        assert!(!gizmo.inside(x, y), "the gizmo covers the controls at {y}");
    }
    assert!(gizmo.inside(x, bottom + 30.0), "the gizmo is just below");
    done(&file);
}
