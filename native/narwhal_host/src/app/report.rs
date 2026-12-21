// SPDX-License-Identifier: GPL-3.0-or-later
//! The Bug Report panel's host side: applies the panel's actions and writes the report
//! the way the Blender host does (`narwhal3d/ui.py submit_bug_report`): the entry is
//! ui_core `report_panel::format_report`, numbered by `next_number` over the existing
//! `BUG_REPORTS.md`, appended to it in the report folder (`NARWHAL3D_REPORT_DIR`, else
//! the source tree's `bug_reports`). Attachments:
//!
//! * screenshot: a capture of the active view (`shots/NNNN.png`, written by the next
//!   frame -- OURS: the Blender host shoots the whole window);
//! * session log: the command line's last lines;
//! * current file: a COPY of the document (`files/NNNN.narwhal`, OURS: .narwhal so exact
//!   masters travel with it); the document keeps its path and its unsaved state;
//! * AI diagnostics and usage monitoring: not implemented in the native host yet (the
//!   panel shows them disabled).
//!
//! Ctrl+C copies the report text to the clipboard and Ctrl+V pastes at the caret (OURS:
//! the box has no selection, so Copy takes the whole text). The GitHub issue page the
//! Blender host offers is not implemented here; the status line says where the report
//! was saved.

use super::{App, Changed};
use narwhal_host_chrome::panels::dialog::DialogKey;
use narwhal_host_chrome::Action as ChromeAction;
use narwhal_ui_core::report_panel as rp;
use narwhal_ui_core::routing::Key;
use std::path::PathBuf;

/// The attachments the native host can honour, in `panels::report::CHECKS` order.
pub(super) const AVAILABLE: [bool; 5] = [true, true, false, true, false];

/// The report folder: `NARWHAL3D_REPORT_DIR`, else the source tree's `bug_reports`.
pub(super) fn report_dir() -> PathBuf {
    std::env::var_os("NARWHAL3D_REPORT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bug_reports")
        })
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// A Bug Report action from the chrome (None: not one).
    pub(super) fn report_action(&mut self, a: &ChromeAction) -> Option<Changed> {
        let r = &mut self.hud.chrome_state.report;
        r.available = AVAILABLE;
        match a {
            ChromeAction::ReportNextCategory => {
                r.category =
                    (r.category + 1) % narwhal_host_chrome::panels::report::CATEGORIES.len();
            }
            ChromeAction::ReportFocus(on) => r.focused = *on,
            ChromeAction::ReportToggle(k) => match AVAILABLE.get(*k) {
                Some(true) => r.checks[*k] = !r.checks[*k],
                _ => {
                    r.status = format!(
                        "{}: not implemented in the native host yet",
                        narwhal_host_chrome::panels::report::CHECKS[*k]
                    );
                }
            },
            ChromeAction::ReportSubmit => {
                let msg = self.submit_report();
                let r = &mut self.hud.chrome_state.report;
                match msg {
                    Ok(m) => {
                        r.text.clear();
                        r.caret = 0;
                        r.focused = false;
                        r.status = m;
                    }
                    Err(e) => r.status = e,
                }
            }
            _ => return None,
        }
        Some(redraw())
    }

    /// Typed keys while the report text has the focus (None: it does not).
    pub(super) fn report_key(&mut self, key: Key, mods: u32, text: &str) -> Option<Changed> {
        let r = &mut self.hud.chrome_state.report;
        if !r.focused || self.hud.chrome_state.dock_tab != narwhal_host_chrome::DockTab::BugReport {
            return None;
        }
        if mods & crate::camera::MOD_CTRL != 0 {
            match key {
                Key::C => {
                    let copied = r.text.clone();
                    r.status = if copied.is_empty() {
                        "Nothing to copy".into()
                    } else {
                        "Copied the report text".into()
                    };
                    if !copied.is_empty() {
                        self.clipboard.set(copied);
                    }
                }
                Key::V => {
                    if let Some(t) = self.clipboard.get() {
                        self.hud.chrome_state.report.insert(&t);
                    }
                }
                _ => return Some(Changed::default()),
            }
            return Some(redraw());
        }
        let r = &mut self.hud.chrome_state.report;
        let k = match key {
            Key::Ret | Key::NumpadEnter => DialogKey::Enter,
            Key::Esc => DialogKey::Escape,
            Key::BackSpace => DialogKey::Backspace,
            Key::Del => DialogKey::Delete,
            Key::Left => DialogKey::Left,
            Key::Right => DialogKey::Right,
            Key::Up => DialogKey::Up,
            Key::Down => DialogKey::Down,
            Key::Home => DialogKey::Home,
            Key::End => DialogKey::End,
            _ => match text.chars().next() {
                Some(c) if !c.is_control() => DialogKey::Char(c),
                _ => return Some(Changed::default()),
            },
        };
        r.key(&k);
        Some(redraw())
    }

    /// Writes the report; Ok(the status line) or Err(why nothing was written).
    fn submit_report(&mut self) -> Result<String, String> {
        let st = self.hud.chrome_state.report.clone();
        if st.text.trim().is_empty() {
            return Err("Type the problem first -- nothing was saved".into());
        }
        let folder = report_dir();
        std::fs::create_dir_all(&folder)
            .map_err(|e| format!("The report folder {} cannot be made: {e}", folder.display()))?;
        let file = folder.join("BUG_REPORTS.md");
        let existing = std::fs::read_to_string(&file).unwrap_or_default();
        let num = rp::next_number(&existing) as i64;
        let mut shot_rel = None;
        if st.checks[0] {
            let rel = format!("shots/{num:04}.png");
            let _ = std::fs::create_dir_all(folder.join("shots"));
            if self.request_capture(Some(folder.join(&rel))).is_ok() {
                shot_rel = Some(rel);
            }
        }
        let log: Option<Vec<String>> = st.checks[1].then(|| {
            let t = self.hud.cmd.transcript();
            t[t.len().saturating_sub(40)..].to_vec()
        });
        let (mut doc_rel, mut doc_error) = (None, None);
        if st.checks[3] {
            let rel = format!("files/{num:04}.narwhal");
            match self.write_report_copy(&folder.join(&rel)) {
                Ok(()) => doc_rel = Some(rel),
                Err(e) => doc_error = Some(format!("could not save the file: {e}")),
            }
        }
        let when = narwhal_host_document::autosave::stamp(std::time::SystemTime::now())
            .map(|s| {
                // YYYYmmdd-HHMMSS -> YYYY-mm-dd HH:MM:SS
                let b = s.as_bytes();
                if b.len() == 15 {
                    format!(
                        "{}-{}-{} {}:{}:{}",
                        &s[0..4],
                        &s[4..6],
                        &s[6..8],
                        &s[9..11],
                        &s[11..13],
                        &s[13..15]
                    )
                } else {
                    s
                }
            })
            .unwrap_or_else(|_| "?".into());
        let entry = rp::format_report(
            num,
            &when,
            st.category_key(),
            &st.text,
            &self.report_context(),
            shot_rel.as_deref(),
            log.as_deref(),
            doc_rel.as_deref(),
            doc_error.as_deref(),
            None,
        );
        use std::io::Write;
        let new = !file.exists();
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .map_err(|e| format!("{}: {e}", file.display()))?;
        if new {
            f.write_all(
                b"# User reports\n\nSubmitted from the application's report panel. \
                  Newest entries appear last.\n\n---\n\n",
            )
            .map_err(|e| e.to_string())?;
        }
        f.write_all(entry.as_bytes()).map_err(|e| e.to_string())?;
        Ok(format!("Saved report #{num} in {}", file.display()))
    }

    /// A copy of the document for a report: the document keeps its path and state.
    fn write_report_copy(&mut self, path: &std::path::Path) -> Result<(), String> {
        self.ensure_authority()?;
        let a = self.history.authority.as_ref().ok_or("no document")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let (snap, _) = a
            .doc
            .narwhal_snapshot()
            .map_err(|e| e.message().to_string())?;
        snap.write(path).map_err(|e| e.message().to_string())?;
        Ok(())
    }

    /// What is needed to reproduce the report (`_bug_context`'s entries).
    fn report_context(&self) -> Vec<(String, rp::ContextValue)> {
        use rp::ContextValue::{List, Scalar};
        let t = self.hud.cmd.transcript();
        let recent = t[t.len().saturating_sub(15)..].to_vec();
        let selected = {
            let mut n = self.selection_names();
            n.sort();
            if n.is_empty() {
                "nothing".to_string()
            } else {
                n.join(", ")
            }
        };
        let doc = self.history.authority.as_ref().map(|a| {
            let title = a
                .doc
                .path()
                .and_then(|p| p.file_name())
                .map_or_else(|| "Untitled".to_string(), |n| n.to_string_lossy().into());
            let units =
                narwhal_host_chrome::panels::dialog::unit_name(a.doc.units().0).unwrap_or("other");
            format!(
                "{title} -- {} object(s), units {units}, {}",
                a.doc.object_ids().len(),
                if a.doc.is_modified() {
                    "UNSAVED changes"
                } else {
                    "saved"
                }
            )
        });
        let views = self
            .scene
            .views
            .iter()
            .enumerate()
            .map(|(k, v)| {
                format!(
                    "{}={}{}",
                    v.name,
                    crate::mode_name(v.mode),
                    if k == self.scene.active {
                        " (active)"
                    } else {
                        ""
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut ctx = vec![
            (
                "Command running".to_string(),
                Scalar(self.runner.active_name().unwrap_or("none").to_string()),
            ),
            (
                "Recent command line (oldest first)".to_string(),
                List(recent),
            ),
            ("Selected".to_string(), Scalar(selected)),
        ];
        if let Some(d) = doc {
            ctx.push(("Document".to_string(), Scalar(d)));
        }
        ctx.push(("Viewports".to_string(), Scalar(views)));
        ctx.push((
            "Build".to_string(),
            Scalar(format!("native host {}", env!("CARGO_PKG_VERSION"))),
        ));
        ctx.push((
            "Window".to_string(),
            Scalar(format!("{} x {}", self.width, self.height)),
        ));
        ctx
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::typed;
    use super::*;
    use crate::document::Document;
    use crate::render::Mode;
    use crate::Scene;
    use narwhal_host_chrome::{DockTab, Target};

    fn mono(t: &str, _: f64) -> f64 {
        t.chars().count() as f64 * 7.0
    }

    /// Typing into the panel and Submit append a numbered entry to BUG_REPORTS.md with
    /// the session log and a copy of the document; the document keeps its unsaved state.
    #[test]
    fn a_report_is_written_from_the_panel() {
        let dir = std::env::temp_dir().join(format!("nw-host-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NARWHAL3D_REPORT_DIR", &dir);
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        a.hud.chrome_state.dock_tab = DockTab::BugReport;
        let press = |a: &mut App, t: Target| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let q = a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(&t)
                .expect("drawn");
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        };
        // Submit with no text refuses and writes nothing.
        press(&mut a, Target::ReportSubmit);
        assert!(a
            .hud
            .chrome_state
            .report
            .status
            .starts_with("Type the problem first"));
        assert!(!dir.join("BUG_REPORTS.md").exists());
        press(&mut a, Target::ReportText);
        assert!(a.hud.chrome_state.report.focused);
        for c in "Gumball vanishes".chars() {
            a.key(Key::Other, 0, &c.to_string());
        }
        assert_eq!(a.hud.chrome_state.report.text, "Gumball vanishes");
        assert!(
            a.scene.selected.is_empty(),
            "typing did not reach the command line"
        );
        // The category list drops down; Behavior is chosen directly.
        press(&mut a, Target::ReportCategory);
        press(&mut a, Target::DropdownItem(1));
        press(&mut a, Target::ReportCheck(1));
        press(&mut a, Target::ReportCheck(3));
        press(&mut a, Target::ReportCheck(2));
        assert!(
            !a.hud.chrome_state.report.checks[2],
            "AI diagnostics are not available"
        );
        assert!(a.hud.chrome_state.report.status.contains("not implemented"));
        press(&mut a, Target::ReportSubmit);
        let md = std::fs::read_to_string(dir.join("BUG_REPORTS.md")).unwrap();
        assert!(md.starts_with("# User reports"), "{md}");
        assert!(md.contains("## #1 -- Behavior -- "), "{md}");
        assert!(md.contains("> Gumball vanishes"), "{md}");
        assert!(md.contains("files/0001.narwhal"), "{md}");
        assert!(md.contains("Line"), "the session log: {md}");
        assert!(dir.join("files/0001.narwhal").exists());
        assert!(a.is_dirty(), "reporting is not saving");
        assert!(a.hud.chrome_state.report.text.is_empty());
        assert!(a
            .hud
            .chrome_state
            .report
            .status
            .starts_with("Saved report #1"));
        // The next report is #2.
        press(&mut a, Target::ReportText);
        a.key(Key::Other, 0, "x");
        press(&mut a, Target::ReportSubmit);
        let md = std::fs::read_to_string(dir.join("BUG_REPORTS.md")).unwrap();
        assert!(md.contains("## #2 -- "), "{md}");
        std::env::remove_var("NARWHAL3D_REPORT_DIR");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Keys reach the caret; Ctrl+C copies the text, Ctrl+V pastes at the caret.
    #[test]
    fn report_text_caret_keys_and_clipboard() {
        let mut a = super::super::tests::app();
        a.hud.chrome_state.dock_tab = DockTab::BugReport;
        a.hud.chrome_state.report.focused = true;
        for c in "ad".chars() {
            a.report_key(Key::A, 0, &c.to_string()).unwrap();
        }
        a.report_key(Key::Left, 0, "").unwrap();
        a.report_key(Key::C, crate::camera::MOD_CTRL, "").unwrap();
        assert_eq!(a.clipboard.get().as_deref(), Some("ad"));
        a.clipboard.set("bc".into());
        a.report_key(Key::V, crate::camera::MOD_CTRL, "").unwrap();
        assert_eq!(a.hud.chrome_state.report.text, "abcd");
        a.report_key(Key::Home, 0, "").unwrap();
        a.report_key(Key::Del, 0, "").unwrap();
        assert_eq!(a.hud.chrome_state.report.text, "bcd");
    }
}

/// A window key as a text-box editing key (Ctrl+A/C/X/V, Shift-selection, caret
/// keys); None for keys a text box ignores.
pub(super) fn text_key(
    key: narwhal_ui_core::routing::Key,
    mods: u32,
    text: &str,
    clipboard: &mut dyn super::Clipboard,
) -> Option<narwhal_host_chrome::text_box::TextKey> {
    use narwhal_host_chrome::text_box::TextKey as T;
    use narwhal_ui_core::routing::Key;
    let shift = mods & crate::camera::MOD_SHIFT != 0;
    if mods & crate::camera::MOD_CTRL != 0 {
        return match key {
            Key::A => Some(T::SelectAll),
            Key::C => Some(T::Copy),
            Key::X => Some(T::Cut),
            Key::V => clipboard.get().map(T::Paste),
            _ => None,
        };
    }
    Some(match key {
        Key::BackSpace => T::Backspace,
        Key::Del => T::Delete,
        Key::Left => T::Left { shift },
        Key::Right => T::Right { shift },
        Key::Home => T::Home { shift },
        Key::End => T::End { shift },
        _ => match text.chars().next() {
            Some(c) if !c.is_control() => T::Char(c),
            _ => return None,
        },
    })
}
