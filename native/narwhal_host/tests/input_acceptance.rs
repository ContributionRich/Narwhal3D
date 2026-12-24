// SPDX-License-Identifier: GPL-3.0-or-later
//! #1135: real headless App events, not a second input implementation.
use narwhal_host::{
    app::App,
    buttons::{Button, Buttons, Release},
    document::Document,
    render::Mode,
    ui, Scene,
};
use narwhal_host_chrome::DockTab;
use narwhal_ui_core::{keymap_policy::MOD_CTRL, routing::Key};

fn app() -> App {
    let mut scene = Scene::new(Document::default(), 640.0, ui::viewport_height(400) as f64);
    scene.maximize(true);
    let mut app = App::new(scene, Mode::Shaded, 400);
    app.hud
        .encode(640, 400, &mut |s: &str, _: f64| {
            s.chars().count() as f64 * 7.0
        })
        .unwrap();
    app.cursor(300.0, 200.0);
    app
}

#[test]
fn quick_right_accepts_but_held_right_opens_a_menu_without_committing() {
    let mut a = app();
    a.type_text("Polyline\n0,0,0\n1,0,0\n1,1,0\n");
    let mut buttons = Buttons::default();
    buttons.press(Button::Right, 300.0, 200.0, 1000.0);
    assert!(buttons.motion(301.0, 200.0).is_empty());
    assert_eq!(buttons.release(Button::Right, 1080.0), Release::Enter);
    a.right_click();
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert_eq!(a.prompt(), "Command:");
    a.type_text("Polyline\n2,0,0\n3,0,0\n3,1,0\n");
    buttons.press(Button::Right, 300.0, 200.0, 2000.0);
    assert_eq!(buttons.release(Button::Right, 2300.0), Release::ContextMenu);
    a.context_menu();
    assert!(a.hud.choose_popup.is_some());
    assert_eq!(
        a.scene.doc.objects.len(),
        1,
        "a hold must not accept the pending polyline"
    );
    assert_ne!(a.prompt(), "Command:");
}

#[test]
fn middle_popup_does_not_select_or_create_geometry() {
    let mut a = app();
    a.type_text("Line\n0,0,0\n1,0,0\n");
    a.scene.selected.clear();
    let mut buttons = Buttons::default();
    buttons.press(Button::Middle, 300.0, 200.0, 0.0);
    assert_eq!(buttons.release(Button::Middle, 80.0), Release::MiddleClick);
    // The default MMB mode: a click does nothing; the popup is the MRU mode's.
    a.middle_click();
    assert!(a.hud.choose_popup.is_none());
    a.recent_commands_popup();
    let (_, rows) = a.hud.choose_popup.as_ref().expect("recent-command popup");
    assert!(rows.iter().any(|r| r == "Line"));
    assert!(a.scene.selected.is_empty());
    assert_eq!(a.scene.doc.objects.len(), 1);
    assert_eq!(a.prompt(), "Command:");
    assert_eq!(
        a.release(300.0, 200.0),
        narwhal_host::app::Changed::default(),
        "no left-button selection press was started"
    );
}

#[test]
fn viewport_typing_and_cjk_composition_commit_once_and_clear_preedit() {
    let mut a = app();
    a.key(Key::Other, 0, "x");
    assert_eq!(a.hud.cmd.text(), "x");
    a.preedit("にほ");
    assert_eq!(a.hud.cmd.preedit(), "にほ");
    assert_eq!(a.hud.cmd.text(), "x", "composition is not committed text");
    a.preedit("にほん");
    a.commit_text("日本語🦀");
    assert_eq!(a.hud.cmd.text(), "x日本語🦀");
    assert_eq!(a.hud.cmd.preedit(), "");
    a.preedit("未確定");
    a.focus_lost();
    assert_eq!(a.hud.cmd.preedit(), "");
    assert_eq!(a.hud.cmd.text(), "x日本語🦀");
}

#[test]
fn focused_report_owns_shortcuts_editing_and_composed_text() {
    let mut a = app();
    a.type_text("Line\n0,0,0\n1,0,0\n");
    a.scene.selected = vec![0];
    a.hud.chrome_state.dock_tab = DockTab::BugReport;
    a.hud.chrome_state.report.focused = true;
    for (name, key) in [("DEL", Key::Del), ("S", Key::Other), ("Q", Key::Other)] {
        let mods = if name == "DEL" { 0 } else { MOD_CTRL };
        assert!(a.shortcut(name, mods).is_none());
        a.key(key, mods, "");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(!a.exit_approved());
    }
    a.preedit("にほん");
    a.commit_text("日本語🦀");
    assert_eq!(a.hud.chrome_state.report.text, "日本語🦀");
    assert_eq!(a.hud.cmd.text(), "");
    assert_eq!(a.hud.cmd.preedit(), "");
    a.key(Key::BackSpace, 0, "");
    assert_eq!(a.hud.chrome_state.report.text, "日本語");
    a.hud.chrome_state.report.focused = false;
    assert!(a.shortcut("DEL", 0).is_some());
    assert!(a.scene.doc.objects.is_empty());
}

#[test]
fn clicking_viewport_returns_keyboard_from_each_dock_field() {
    use narwhal_host_chrome::panels::ai::AiField;
    for tab in [DockTab::BugReport, DockTab::AiAssistant, DockTab::Library] {
        let mut a = app();
        a.hud.chrome_state.dock_tab = tab;
        match tab {
            DockTab::BugReport => a.hud.chrome_state.report.focused = true,
            DockTab::AiAssistant => a.hud.chrome_state.ai.focus = Some(AiField::Message),
            DockTab::Library => a.hud.chrome_state.library.search_focused = true,
            _ => unreachable!(),
        }
        assert!(a.text_field_focused());
        a.commit_text("日本語🦀");
        let text = match tab {
            DockTab::BugReport => &a.hud.chrome_state.report.text,
            DockTab::AiAssistant => &a.hud.chrome_state.ai.message,
            DockTab::Library => &a.hud.chrome_state.library.query,
            _ => unreachable!(),
        };
        assert_eq!(text, "日本語🦀");
        assert_eq!(a.hud.cmd.text(), "");
        a.press_with(300.0, 200.0, false, false);
        a.release(300.0, 200.0);
        assert!(
            !a.text_field_focused(),
            "{tab:?} retained keyboard focus after viewport click"
        );
        a.key(Key::Other, 0, "x");
        assert_eq!(a.hud.cmd.text(), "x");
    }
}

#[test]
fn maximize_shortcut_uses_the_same_focused_widget_gate() {
    use narwhal_host_chrome::Dialog;
    let mut a = app();
    let initial = a.scene.maximized;
    assert!(
        a.shortcut("M", MOD_CTRL).is_some(),
        "the window shortcut must route through App"
    );
    assert_ne!(a.scene.maximized, initial);
    // A second Ctrl+M restores.
    assert!(a.shortcut("M", MOD_CTRL).is_some());
    assert_eq!(a.scene.maximized, initial);
    let maximized = a.scene.maximized;
    a.hud.chrome_state.dock_tab = DockTab::Library;
    a.hud.chrome_state.library.search_focused = true;
    assert!(a.shortcut("M", MOD_CTRL).is_none());
    assert_eq!(a.scene.maximized, maximized);
    a.hud.dialog = Some(Dialog::units(2, 0.01));
    assert!(a.shortcut("M", MOD_CTRL).is_none());
    assert!(a.shortcut("Q", MOD_CTRL).is_none());
    a.commit_text("25");
    let Some(Dialog::Units(units)) = &a.hud.dialog else {
        panic!("dialog remains open")
    };
    assert!(units.tolerance.ends_with("25"));
    assert_eq!(a.hud.cmd.text(), "");
    assert_eq!(a.scene.maximized, maximized);
    assert!(!a.exit_approved());
}
