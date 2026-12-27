// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved workspaces (#1274) through the command line and the settings folder.
use super::*;
use crate::app::tests::typed;
use crate::render::Mode;

struct Folder(PathBuf);

impl Folder {
    fn new(label: &str) -> Self {
        let name = format!("nw-workspace-{}-{label}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }

    /// A session that keeps its settings here, as a start of the app does.
    fn session(&self) -> App {
        let mut a = crate::keys::tests::chrome_app();
        a.load_prefs(self.0.join("prefs.json"));
        a
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join("workspaces").join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// What the command says to `line`.
fn say(a: &mut App, line: &str) -> String {
    a.hud.cmd.message("before");
    typed(a, &format!("{line}\n"));
    let t = a.hud.cmd.transcript().join("\n");
    let said = t.rsplit("before\n").next().unwrap();
    let ours = |l: &&str| l.starts_with("Workspace: ") && !l.contains("Save, open, list");
    said.lines().filter(ours).collect::<Vec<_>>().join("\n")
}

/// Everything a workspace holds.
type Shown = (
    Vec<(String, [f64; 4], Mode)>,
    (usize, bool),
    (DockTab, bool, Option<[f64; 4]>, f64),
    Option<String>,
);

fn shown(a: &App) -> Shown {
    let (s, st) = (&a.scene, &a.hud.chrome_state);
    let views = s.views.iter().zip(&s.rects);
    (
        views.map(|(v, r)| (v.name.clone(), *r, v.mode)).collect(),
        (s.active, s.maximized),
        (st.dock_tab, st.dock_open, st.dock_float, st.dock_width),
        st.active_tab.clone(),
    )
}

/// Two panes side by side in their own modes, a wide dock on Display and another tab.
fn drafting(a: &mut App) {
    a.scene.active = 0;
    a.scene.maximize(false);
    for _ in 0..2 {
        a.scene.active = a.scene.views.len() - 1;
        a.scene.close_view().unwrap();
    }
    a.scene.active = 1;
    a.set_mode(Mode::Wireframe);
    a.hud.chrome_state.dock_width = 333.0;
    a.show_dock(DockTab::Display);
    let tabs = narwhal_host_chrome::content::toolbar_tabs().unwrap();
    a.hud.chrome_state.active_tab = Some(tabs[2].0.clone());
}

/// Saved, changed, opened in a new session: the window is as it was saved, the angle of
/// a view that stays is not touched and the document is not changed.
#[test]
fn a_saved_workspace_comes_back_after_a_restart() {
    let f = Folder::new("restart");
    let mut a = f.session();
    let first = shown(&a);
    drafting(&mut a);
    let saved = shown(&a);
    assert_ne!(saved, first);
    assert_eq!(saved.0.len(), 2);
    assert_eq!(
        say(&mut a, "Workspace Save My Drafting"),
        "Workspace: \"My Drafting\" saved"
    );
    let mut b = f.session();
    typed(&mut b, "4View\n");
    assert_ne!(shown(&b).0, saved.0);
    let k = b.scene.views.iter().position(|v| v.name == saved.0[0].0);
    let turned = [0.5, 0.5, 0.5, 0.5];
    b.scene.views[k.unwrap()].camera.rotation = turned;
    let undo = b.history.can_undo();
    assert_eq!(
        say(&mut b, "Workspace Open my drafting"),
        "Workspace: \"My Drafting\" opened"
    );
    assert_eq!(shown(&b), saved);
    assert_eq!(b.scene.views[0].camera.rotation, turned);
    assert_eq!(b.mode, Mode::Wireframe);
    assert_eq!(b.history.can_undo(), undo);
    let inside = |v: &crate::View| v.camera.width < b.scene.area[2] * 0.75;
    assert!(b.scene.views.iter().all(inside), "the panes are laid out");
}

/// A floating dock is kept in logical pixels, and comes back inside a smaller window; a
/// closed dock stays closed.
#[test]
fn the_dock_floats_and_closes_as_saved() {
    let f = Folder::new("dock");
    let mut a = f.session();
    let (w, h) = (f64::from(a.width), f64::from(a.height));
    a.set_dock_float(Some([w - 310.0, h - 260.0, 300.0, 250.0]));
    let saved = a.hud.chrome_state.dock_float;
    assert_eq!(
        say(&mut a, "Workspace Save Float"),
        "Workspace: \"Float\" saved"
    );
    let scale = a.hud.chrome_state.scale;
    let text = std::fs::read_to_string(f.file("Float.json")).unwrap();
    let kept = WorkspaceLayout::from_json(&text).unwrap().panels[0].floating;
    assert!((kept.unwrap().width - 300.0 / scale).abs() < 1e-9);
    a.set_dock_float(None);
    say(&mut a, "Workspace Open Float");
    let back = a.hud.chrome_state.dock_float.unwrap();
    assert!((0..4).all(|k| (back[k] - saved.unwrap()[k]).abs() < 1e-6));
    a.set_dock_float(None);
    a.resize((w / 2.0) as u32, (h / 2.0) as u32);
    say(&mut a, "Workspace Open Float");
    let [x, y, fw, fh] = a.hud.chrome_state.dock_float.unwrap();
    let fits = x >= 0.0 && y >= 0.0 && x + fw <= w / 2.0 + 1.0 && y + fh <= h / 2.0 + 1.0;
    assert!(fits, "{x} {y} {fw} {fh}");
    a.set_dock_float(None);
    a.set_dock_open(false);
    say(&mut a, "Workspace Save Closed");
    a.set_dock_open(true);
    say(&mut a, "Workspace Open Closed");
    assert!(!a.hud.chrome_state.dock_open);
    assert_eq!(a.hud.chrome_state.dock_float, None);
}

/// Reset goes back to a new installation's window and keeps the saved workspaces.
#[test]
fn reset_shows_the_window_of_a_new_installation() {
    let f = Folder::new("reset");
    let mut a = f.session();
    let first = shown(&a);
    drafting(&mut a);
    say(&mut a, "Workspace Save Drafting");
    a.scene.maximize(true);
    a.set_mode(first.0[0].2);
    assert_eq!(
        say(&mut a, "Workspace Reset"),
        "Workspace: the arrangement of a new installation"
    );
    assert_eq!(shown(&a), first);
    assert_eq!(say(&mut a, "Workspace List"), "Workspace: Drafting");
}

/// Exported, sent, imported: kept under its name and opened. Nothing is overwritten.
#[test]
fn a_workspace_is_shared_as_a_file() {
    let (f, other) = (Folder::new("export"), Folder::new("import"));
    let mut a = f.session();
    drafting(&mut a);
    let sent = other.0.join("Shared one.json");
    let path = sent.display().to_string();
    assert_eq!(
        say(&mut a, &format!("Workspace Export {path}")),
        format!("Workspace: written to {path}")
    );
    let refused = say(&mut a, &format!("Workspace Export {path}"));
    assert!(
        refused.ends_with("exists already; nothing written"),
        "{refused}"
    );
    let odd = other.0.join("B\u{fc}ro (2)");
    say(&mut a, &format!("Workspace Export {}", odd.display()));
    assert_eq!(read(&odd.with_extension("json")).unwrap().name, "Workspace");
    let mut b = other.session();
    let import = format!("Workspace Import \"{path}\"");
    assert_eq!(say(&mut b, &import), "Workspace: \"Shared one\" opened");
    assert_eq!(shown(&b), shown(&a));
    assert_eq!(say(&mut b, "Workspace List"), "Workspace: Shared one");
    assert_eq!(
        say(&mut b, &import),
        "Workspace: \"Shared one\" not imported: there is a workspace of this name"
    );
}

/// A file that cannot be used is named with the reason and nothing moves.
#[test]
fn a_damaged_or_missing_workspace_changes_nothing() {
    let f = Folder::new("damaged");
    let mut a = f.session();
    drafting(&mut a);
    say(&mut a, "Workspace Save Good");
    let good = std::fs::read_to_string(f.file("Good.json")).unwrap();
    std::fs::write(f.file("Cut.json"), &good[..good.len() / 2]).unwrap();
    let gap = good.replacen("\"active_pane\": 1", "\"active_pane\": 9", 1);
    assert_ne!(gap, good);
    std::fs::write(f.file("Gap.json"), gap).unwrap();
    typed(&mut a, "4View\n");
    let before = shown(&a);
    for (line, why) in [
        (
            "Workspace Open Cut",
            "\"Cut\" cannot be opened: the workspace file is not",
        ),
        (
            "Workspace Open Gap",
            "\"Gap\" cannot be opened: the viewport panes are not",
        ),
        ("Workspace Open None", "no workspace \"None\""),
        ("Workspace Delete None", "no workspace \"None\""),
        (
            "Workspace Import nowhere.json",
            "nowhere.json not imported: ",
        ),
        ("Workspace Save a/b", "\"a/b\" not saved: "),
        ("Workspace Save ../up", "\"../up\" not saved: "),
        (
            "Workspace Save con",
            "\"con\" not saved: this name is reserved",
        ),
        (
            "Workspace Save COM1.x",
            "\"COM1.x\" not saved: this name is reserved",
        ),
    ] {
        let t = say(&mut a, line);
        assert!(t.contains(why), "{line}: {t}");
        assert_eq!(shown(&a), before, "{line}");
    }
    assert_eq!(
        say(&mut a, "Workspace List"),
        "Workspace: Cut\nWorkspace: Gap\nWorkspace: Good"
    );
    assert_eq!(
        std::fs::read_dir(f.0.join("workspaces")).unwrap().count(),
        3
    );
    assert!(!f.0.join("up.json").exists());
}

/// Asked step by step, a name in use replaced in its own file, and one deleted.
#[test]
fn the_command_asks_and_replaces_and_deletes() {
    let f = Folder::new("asks");
    let mut a = f.session();
    assert_eq!(say(&mut a, "Workspace List"), "Workspace: none saved");
    let t = say(&mut a, "Workspace");
    assert!(
        t.contains("choose Open, Save, Reset, List, Delete, Import, Export"),
        "{t}"
    );
    typed(&mut a, "Save\n");
    assert!(a
        .hud
        .cmd
        .transcript()
        .join("\n")
        .contains("Workspace name:"));
    typed(&mut a, "One\n");
    assert!(f.file("One.json").exists());
    drafting(&mut a);
    let now = shown(&a);
    assert_eq!(
        say(&mut a, "Workspace Save ONE"),
        "Workspace: \"ONE\" replaced"
    );
    assert_eq!(
        std::fs::read_dir(f.0.join("workspaces")).unwrap().count(),
        1
    );
    typed(&mut a, "4View\n");
    say(&mut a, "Workspace Open one");
    assert_eq!(shown(&a), now);
    assert_eq!(
        say(&mut a, "Workspace Delete one"),
        "Workspace: \"One\" deleted"
    );
    assert!(!f.file("One.json").exists());
    typed(&mut a, "Workspace\n");
    assert!(a.doc_prompt.is_some());
    typed(&mut a, "\n");
    assert!(a.doc_prompt.is_none(), "Enter ends it");
}

/// A workspace of another program version: what this one does not have is said, the rest
/// is shown. Without exact panes the plain arrangement counts.
#[test]
fn what_is_not_known_here_is_said() {
    let f = Folder::new("other");
    let mut a = f.session();
    drafting(&mut a);
    let mut w = WorkspaceLayout::default_layout();
    w.name = "Other".into();
    w.viewports = ViewportLayout::Two;
    for p in &mut w.panels {
        p.dock = if p.dock == DockArea::Right {
            DockArea::Bottom
        } else {
            p.dock
        };
    }
    w.screen = Some(Screen {
        active_tab: Some("No Such Tab".into()),
        ..Screen::default()
    });
    write(&f.file("Other.json"), &w).unwrap();
    assert_eq!(
        say(&mut a, "Workspace Open Other"),
        "Workspace: \"Other\" opened\n\
         Workspace: panels on the bottom are shown on the right\n\
         Workspace: there is no toolbar tab \"No Such Tab\""
    );
    let names: Vec<_> = a.scene.views.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["Top", "Perspective"]);
}

/// Every panel and toolbar tab can be in a workspace.
#[test]
fn every_panel_and_tab_is_saved() {
    let f = Folder::new("every");
    let mut a = f.session();
    for (tab, _) in narwhal_host_chrome::content::toolbar_tabs().unwrap() {
        a.hud.chrome_state.active_tab = Some(tab.clone());
        let t = say(&mut a, "Workspace Save Tab");
        assert!(
            t.ends_with("saved") || t.ends_with("replaced"),
            "{tab}: {t}"
        );
        a.hud.chrome_state.active_tab = None;
        say(&mut a, "Workspace Open Tab");
        assert_eq!(a.hud.chrome_state.active_tab, Some(tab));
    }
    for tab in DockTab::ALL {
        a.hud.chrome_state.dock_tab = tab;
        say(&mut a, "Workspace Save Panel");
        a.hud.chrome_state.dock_tab = DockTab::Layers;
        say(&mut a, "Workspace Open Panel");
        assert_eq!(a.hud.chrome_state.dock_tab, tab);
    }
}
