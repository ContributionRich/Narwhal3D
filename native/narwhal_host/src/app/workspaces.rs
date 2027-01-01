// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved workspaces (#1274): the arrangement of the window under a name, one file each in
//! the `workspaces` folder beside the preferences file
//! (`narwhal_ui_core::workspace_layout`). `Workspace` saves, opens, lists and deletes
//! them, goes back to the arrangement of a new installation, and reads or writes one as a
//! file to share.
//!
//! A workspace holds the viewport panes with their display modes, the right dock (its
//! open panel, width, and whether it is closed or floating) and the toolbar tab in front.
//! Nothing of the document is in it: opening one keeps the angle of every view that is
//! still shown.
use super::docstate::DocPrompt;
use super::{App, Changed};
use crate::camera::NAMED_VIEWS;
use narwhal_host_chrome::DockTab;
use narwhal_ui_core::workspace_layout::{
    DockArea, Pane, PanelPlacement, Rect, Screen, ViewportLayout, WorkspaceLayout,
    WORKSPACE_VERSION,
};
use std::path::{Path, PathBuf};

const NAME: &str = "Workspace";

/// What `Workspace` asks for first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Open,
    Save,
    Reset,
    List,
    Delete,
    Import,
    Export,
}

impl Choice {
    const ALL: [Choice; 7] = [
        Choice::Open,
        Choice::Save,
        Choice::Reset,
        Choice::List,
        Choice::Delete,
        Choice::Import,
        Choice::Export,
    ];

    fn word(self) -> &'static str {
        match self {
            Choice::Open => "Open",
            Choice::Save => "Save",
            Choice::Reset => "Reset",
            Choice::List => "List",
            Choice::Delete => "Delete",
            Choice::Import => "Import",
            Choice::Export => "Export",
        }
    }
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// The panel's id in a workspace file.
fn panel_id(tab: DockTab) -> &'static str {
    match tab {
        DockTab::Layers => "layers",
        DockTab::Properties => "properties",
        DockTab::Display => "display",
        DockTab::Sketch => "sketch",
        DockTab::BugReport => "bug-report",
        DockTab::Library => "library",
        DockTab::AiAssistant => "ai",
    }
}

/// The characters a workspace name may have are those of a file name everywhere; these
/// words are devices on Windows.
fn device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_ascii_uppercase();
    let port = |p: &str| {
        let n = stem.strip_prefix(p).unwrap_or("");
        n.len() == 1 && n.as_bytes()[0].is_ascii_digit()
    };
    ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || port("COM") || port("LPT")
}

fn read(path: &Path) -> Result<WorkspaceLayout, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    WorkspaceLayout::from_json(&text).map_err(|e| e.to_string())
}

/// Checked before anything is touched: a name with `/` or `..` would leave the folder.
/// All or nothing: a file that cannot be written completely leaves the old one.
fn write(path: &Path, w: &WorkspaceLayout) -> Result<(), String> {
    if let Some(e) = w.validate().first() {
        return Err(e.to_string());
    }
    let text = w.to_json().map_err(|e| e.to_string())?;
    if let Some(folder) = path.parent().filter(|f| !f.as_os_str().is_empty()) {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    let part = path.with_extension(format!("{}.part", std::process::id()));
    let written = std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, path));
    written.map_err(|e| {
        std::fs::remove_file(&part).ok();
        e.to_string()
    })
}

impl App {
    /// `Workspace`, typed with or without its answers ("Workspace Open Drafting").
    pub(super) fn workspace_command(&mut self, rest: &str) -> Changed {
        self.hud.cmd.set_last(NAME);
        let (word, name) = rest.split_once(' ').unwrap_or((rest, ""));
        self.doc_prompt = Some(DocPrompt::Workspace(None));
        if word.is_empty() {
            self.ask_states();
            return quiet();
        }
        let c = self.doc_prompt_input(word);
        match self.doc_prompt {
            Some(DocPrompt::Workspace(Some(_))) if !name.trim().is_empty() => {
                self.doc_prompt_input(name)
            }
            _ => c,
        }
    }

    pub(super) fn workspace_question(choice: Option<Choice>) -> String {
        match choice {
            None => {
                let words = Choice::ALL.map(Choice::word);
                format!("{NAME}: choose {}", words.join(", "))
            }
            Some(Choice::Import) => "Workspace file to import:".into(),
            Some(Choice::Export) => "Workspace file to write:".into(),
            Some(_) => "Workspace name:".into(),
        }
    }

    /// The typed answer: first the choice, then the name or the file.
    pub(super) fn workspace_input(&mut self, choice: Option<Choice>, line: &str) -> Changed {
        if line.is_empty() {
            self.doc_prompt = Some(DocPrompt::Workspace(choice));
            return self.doc_prompt_cancel();
        }
        let result = match choice {
            None => {
                let found = Choice::ALL
                    .into_iter()
                    .find(|c| c.word().eq_ignore_ascii_case(line));
                match found {
                    Some(Choice::List) => Ok(self.list_workspaces()),
                    Some(Choice::Reset) => {
                        self.show_workspace(&Self::first_workspace());
                        Ok("the arrangement of a new installation".into())
                    }
                    _ => {
                        if found.is_none() {
                            self.hud.cmd.message(format!("Unknown option \"{line}\""));
                        }
                        self.doc_prompt = Some(DocPrompt::Workspace(found));
                        self.ask_states();
                        return quiet();
                    }
                }
            }
            Some(Choice::Open) => self.open_workspace(line),
            Some(Choice::Save) => self.save_workspace(line),
            Some(Choice::Delete) => self.delete_workspace(line),
            Some(Choice::Import) => self.import_workspace(line),
            Some(Choice::Export) => self.export_workspace(line),
            Some(Choice::List | Choice::Reset) => return quiet(),
        };
        let text = result.unwrap_or_else(|e| e);
        for l in text.lines() {
            self.hud.cmd.message(format!("{NAME}: {l}"));
        }
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            ..Default::default()
        }
    }

    fn workspace_folder(&self) -> Result<PathBuf, String> {
        let prefs = self.prefs_path.as_ref();
        let prefs = prefs.ok_or("this session keeps no settings")?;
        Ok(prefs.with_file_name("workspaces"))
    }

    /// The saved workspaces: name and file, by name.
    fn workspaces(&self) -> Vec<(String, PathBuf)> {
        let folder = self.workspace_folder().ok();
        let files = folder.and_then(|f| std::fs::read_dir(f).ok());
        let mut out: Vec<(String, PathBuf)> = files
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let path = e.ok()?.path();
                let json = path.extension()?.eq_ignore_ascii_case("json");
                let name = path.file_stem()?.to_str()?.to_string();
                json.then_some((name, path))
            })
            .collect();
        out.sort_by_key(|(n, _)| n.to_ascii_lowercase());
        out
    }

    fn find_workspace(&self, name: &str) -> Result<(String, PathBuf), String> {
        self.workspaces()
            .into_iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("no workspace \"{name}\""))
    }

    fn list_workspaces(&self) -> String {
        let names: Vec<String> = self.workspaces().into_iter().map(|(n, _)| n).collect();
        match names.is_empty() {
            true => "none saved".into(),
            false => names.join("\n"),
        }
    }

    fn open_workspace(&mut self, name: &str) -> Result<String, String> {
        let (name, path) = self.find_workspace(name)?;
        let w = read(&path).map_err(|e| format!("\"{name}\" cannot be opened: {e}"))?;
        let mut said = vec![format!("\"{name}\" opened")];
        said.extend(self.show_workspace(&w));
        Ok(said.join("\n"))
    }

    fn save_workspace(&mut self, name: &str) -> Result<String, String> {
        let not = |e: String| format!("\"{name}\" not saved: {e}");
        if device(name) {
            return Err(not("this name is reserved on Windows".into()));
        }
        let old = self.find_workspace(name).ok();
        let folder = self.workspace_folder().map_err(not)?;
        let path = folder.join(format!("{name}.json"));
        let path = old.as_ref().map_or(path, |(_, p)| p.clone());
        write(&path, &self.workspace(name)).map_err(not)?;
        Ok(match old {
            Some(_) => format!("\"{name}\" replaced"),
            None => format!("\"{name}\" saved"),
        })
    }

    fn delete_workspace(&mut self, name: &str) -> Result<String, String> {
        let (name, path) = self.find_workspace(name)?;
        std::fs::remove_file(path).map_err(|e| format!("\"{name}\" not deleted: {e}"))?;
        Ok(format!("\"{name}\" deleted"))
    }

    fn export_workspace(&mut self, file: &str) -> Result<String, String> {
        let mut path = PathBuf::from(file);
        if path.extension().is_none() {
            path.set_extension("json");
        }
        if path.exists() {
            return Err(format!(
                "{} exists already; nothing written",
                path.display()
            ));
        }
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let mut w = self.workspace(name);
        if !w.validate().is_empty() {
            // A file may have a name that a workspace cannot.
            w.name = NAME.into();
        }
        write(&path, &w).map_err(|e| format!("{} not written: {e}", path.display()))?;
        Ok(format!("written to {}", path.display()))
    }

    /// The file is kept under the name in it, and opened.
    fn import_workspace(&mut self, file: &str) -> Result<String, String> {
        let w = read(Path::new(file)).map_err(|e| format!("{file} not imported: {e}"))?;
        let not = |e: String| format!("\"{}\" not imported: {e}", w.name);
        if device(&w.name) {
            return Err(not("this name is reserved on Windows".into()));
        }
        if self.find_workspace(&w.name).is_ok() {
            return Err(not("there is a workspace of this name".into()));
        }
        let folder = self.workspace_folder().map_err(not)?;
        write(&folder.join(format!("{}.json", w.name)), &w).map_err(not)?;
        self.open_workspace(&w.name.clone())
    }

    /// The window as it is now.
    fn workspace(&self, name: &str) -> WorkspaceLayout {
        let st = &self.hud.chrome_state;
        let float = st.dock_float.map(|r| r.map(|v| v / st.scale));
        let panels = DockTab::ALL.iter().enumerate();
        let panels = panels.map(|(k, &tab)| PanelPlacement {
            id: panel_id(tab).into(),
            dock: match float {
                Some(_) => DockArea::Floating,
                None => DockArea::Right,
            },
            order: k as u32,
            tab_group: 0,
            floating: float.map(|[x, y, width, height]| Rect {
                x,
                y,
                width,
                height,
            }),
            visible: st.dock_open,
        });
        let s = &self.scene;
        let panes: Vec<Pane> = (s.views.iter().zip(&s.rects))
            .map(|(v, r)| Pane {
                view: match NAMED_VIEWS.iter().find(|n| n.name == v.name) {
                    Some(n) => n.name.into(),
                    // Turned away from its named view: the nearest thing to come back to.
                    None if v.camera.parallel => "Top".into(),
                    None => "Perspective".into(),
                },
                rect: *r,
                mode: Some(crate::mode_name(v.mode).into()),
            })
            .collect();
        WorkspaceLayout {
            version: WORKSPACE_VERSION,
            name: name.into(),
            viewports: match panes.len() {
                _ if s.maximized => ViewportLayout::One,
                1 => ViewportLayout::One,
                2 => ViewportLayout::Two,
                _ => ViewportLayout::Four,
            },
            active_keymap: None,
            panels: panels.collect(),
            toolbars: Vec::new(),
            screen: Some(Screen {
                active_panel: Some(panel_id(st.dock_tab).into()),
                active_tab: st.active_tab.clone(),
                right_width: Some(st.dock_width),
                panes,
                active_pane: s.active as u32,
                maximized: s.maximized,
            }),
        }
    }

    /// The arrangement of a new installation.
    fn first_workspace() -> WorkspaceLayout {
        let panels = DockTab::ALL.iter().enumerate();
        WorkspaceLayout {
            version: WORKSPACE_VERSION,
            name: "Default".into(),
            viewports: ViewportLayout::Four,
            active_keymap: None,
            panels: panels
                .map(|(k, &tab)| PanelPlacement {
                    id: panel_id(tab).into(),
                    dock: DockArea::Right,
                    order: k as u32,
                    tab_group: 0,
                    floating: None,
                    visible: true,
                })
                .collect(),
            toolbars: Vec::new(),
            screen: Some(Screen {
                active_panel: Some(panel_id(DockTab::Layers).into()),
                active_tab: None,
                right_width: Some(narwhal_host_chrome::metrics::RIGHT_PANEL_W),
                ..Screen::default()
            }),
        }
    }

    /// Arranges the window. Returns what of `w` this version cannot show.
    fn show_workspace(&mut self, w: &WorkspaceLayout) -> Vec<String> {
        let mut missing = Vec::new();
        let screen = w.screen.clone().unwrap_or_default();
        let known = |id: &str| DockTab::ALL.into_iter().find(|t| panel_id(*t) == id);
        // The six panels share one place: the one in front decides, else the first.
        let mut ours: Vec<&PanelPlacement> =
            w.panels.iter().filter(|p| known(&p.id).is_some()).collect();
        ours.sort_by_key(|p| (p.tab_group, p.order));
        let front = screen.active_panel.as_deref();
        let place = ours.iter().find(|p| Some(p.id.as_str()) == front);
        let place = place.or(ours.first()).copied();
        if let Some(tab) = front.and_then(known) {
            self.hud.chrome_state.dock_tab = tab;
        }
        if let Some(width) = screen.right_width {
            let least = narwhal_host_chrome::Chrome::DOCK_MIN_W;
            self.hud.chrome_state.dock_width = width.max(least);
        }
        if let Some(p) = place {
            let scale = self.hud.chrome_state.scale;
            let float = p.floating.filter(|_| p.dock == DockArea::Floating);
            self.hud.chrome_state.dock_float = float.map(|r| {
                // All of its title inside the window, whatever screen it was made on.
                let [x, y, w, h] = [r.x, r.y, r.width, r.height].map(|v| v * scale);
                if self.width == 0 {
                    return [x, y, w, h];
                }
                let (ww, wh) = (f64::from(self.width), f64::from(self.height));
                let (w, h) = (w.min(ww), h.min(wh));
                [x.clamp(0.0, ww - w), y.clamp(0.0, wh - h), w, h]
            });
            self.hud.chrome_state.dock_open = p.visible;
            if !matches!(p.dock, DockArea::Floating | DockArea::Right) {
                missing.push(format!(
                    "panels on the {} are shown on the right",
                    p.dock.id()
                ));
            }
        }
        self.show_tab(screen.active_tab.as_deref(), &mut missing);
        let mode = |p: &Pane| p.mode.as_deref().and_then(crate::mode_named);
        let panes: Vec<_> = (screen.panes.iter())
            .map(|p| (p.view.as_str(), p.rect, mode(p)))
            .collect();
        if panes.is_empty() {
            match w.viewports {
                ViewportLayout::Four => self.scene.four_views(),
                ViewportLayout::One => self.scene.maximize(true),
                ViewportLayout::Two => self.scene.show_panes(
                    &[
                        ("Top", [0.0, 0.0, 0.5, 1.0], None),
                        ("Perspective", [0.5, 0.0, 1.0, 1.0], None),
                    ],
                    1,
                    false,
                ),
            }
        } else {
            let active = screen.active_pane as usize;
            self.scene.show_panes(&panes, active, screen.maximized);
        }
        self.mode = self.scene.views[self.scene.active].mode;
        if self.width > 0 {
            self.resize(self.width, self.height);
        }
        missing
    }

    fn show_tab(&mut self, tab: Option<&str>, missing: &mut Vec<String>) {
        let tabs = narwhal_host_chrome::content::toolbar_tabs().unwrap_or_default();
        match tab {
            Some(t) if !tabs.iter().any(|(n, _)| n == t) => {
                missing.push(format!("there is no toolbar tab \"{t}\""));
            }
            t => self.hud.chrome_state.active_tab = t.map(str::to_string),
        }
    }
}

#[cfg(test)]
#[path = "workspaces_tests.rs"]
mod tests;
