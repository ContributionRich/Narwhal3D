// SPDX-License-Identifier: GPL-3.0-or-later
//! Help (F1) and the Options window, as the Python app's commands:
//!
//! * `Help` lists the commands (Python `HelpCmd`: "Commands:" then one per line). The
//!   native catalog carries no descriptions, so each row says whether the native host
//!   runs it or refuses it by name (rule 4: never a description it does not have).
//! * `OptionsImport` / `OptionsExport` run in `nzcmds` (#1303 slice C); this module's
//!   test still holds their alias round trip.

use super::{App, Changed};

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

impl App {
    /// Options / Help typed.
    pub(super) fn help_options_command(&mut self, line: &str) -> Option<Changed> {
        let word = line
            .split_whitespace()
            .next()?
            .trim_start_matches(['_', '-', '!']);
        if word.eq_ignore_ascii_case("Options") {
            self.hud.cmd.set_last("Options");
            return Some(self.options_open());
        }
        if word.eq_ignore_ascii_case("Help") {
            self.hud.cmd.set_last("Help");
            self.help_list();
            return Some(quiet());
        }
        None
    }

    /// The Options window on the saved AutoSave settings (the preferences file, else
    /// the defaults: 20 minutes, 10 copies).
    fn options_open(&mut self) -> Changed {
        use narwhal_host_document::autosave::{DEFAULT_MINUTES, KEEP};
        if self.hud.chrome.is_none() {
            self.hud
                .cmd
                .message("Options: the Options window needs the application window");
            return quiet();
        }
        let prefs = self
            .prefs_path
            .as_deref()
            .map(narwhal_application_core::user_settings::read_preferences)
            .unwrap_or_default();
        let int = |k: &str, d: i64| prefs.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
        let minutes = int("autosave_minutes", DEFAULT_MINUTES as i64);
        let keep = int("autosave_keep", KEEP as i64);
        let note =
            if std::env::var("NARWHAL3D_AUTOSAVE_MINUTES").is_ok_and(|v| !v.trim().is_empty()) {
                "NARWHAL3D_AUTOSAVE_MINUTES overrides the interval"
            } else {
                ""
            };
        let mut dialog =
            narwhal_host_chrome::panels::options_dialog::OptionsDialog::new(minutes, keep, note);
        dialog.gizmo = self.hud.view_gizmo_enabled;
        dialog.gizmo_all_panes = self.hud.view_gizmo_all_panes;
        dialog.compact = self.hud.chrome_state.compact;
        dialog.labels = self.hud.chrome_state.toolbar_labels;
        self.open_dialog(
            narwhal_host_chrome::Dialog::Options(dialog),
            super::dialogs::Purpose::Options,
        );
        quiet()
    }

    /// OK in the Options window (Python `apply_options_dialog`): saved to the
    /// preferences file and applied to the running AutoSave. Returns the line to log.
    pub(super) fn apply_options(&mut self, minutes: i64, keep: i64) -> String {
        if let Some(path) = self.prefs_path.clone() {
            let written = narwhal_application_core::user_settings::update_preferences(&path, |d| {
                d.insert("autosave_minutes".into(), minutes.into());
                d.insert("autosave_keep".into(), keep.into());
            });
            if let Err(e) = written {
                return format!("Options: could not save AutoSave settings: {e}");
            }
        }
        let env = std::env::var("NARWHAL3D_AUTOSAVE_MINUTES").is_ok_and(|v| !v.trim().is_empty());
        if let Some(s) = self.autosave_settings.as_mut() {
            if !env {
                s.minutes = minutes as f64;
            }
            s.keep = keep as usize;
        }
        if let Some((_, _, auto)) = self.autosave.as_mut() {
            if !env {
                let _ = auto.set_minutes(minutes as f64);
            }
            auto.set_keep(keep as usize);
        }
        let every = if minutes == 0 {
            "off".to_string()
        } else {
            format!("every {minutes} min")
        };
        format!("Options: AutoSave {every}, keeping {keep} recovery copies")
    }

    /// #1815: applies the compact layout preset and the toolbar labels setting (the
    /// Options window) and keeps both in the preferences file. The viewports are laid
    /// out again when the strip's height changes.
    pub(super) fn set_layout_preset(&mut self, compact: bool, labels: bool) {
        let resized = self.hud.chrome_state.compact != compact;
        self.hud.chrome_state.compact = compact;
        self.hud.chrome_state.toolbar_labels = labels;
        if let Some(path) = self.prefs_path.clone() {
            let written = crate::prefs::update(&path, |d| {
                d.insert("compact_layout".into(), compact.into());
                d.insert("toolbar_labels".into(), labels.into());
            });
            if let Err(e) = written {
                self.hud.cmd.message(format!("Options: {e}"));
            }
        }
        if resized && self.width > 0 {
            self.resize(self.width, self.height);
        }
    }

    fn help_list(&mut self) {
        let mut rows: Vec<String> = self
            .runner
            .catalog()
            .entries()
            .iter()
            .map(|e| {
                let state = if crate::commands::refusal(&e.key).is_some() {
                    "refused: not built in the native host yet"
                } else {
                    "available"
                };
                format!("  {:<22} {state}", e.name)
            })
            .collect();
        rows.sort_by_key(|r| r.to_lowercase());
        self.hud.cmd.message("Commands:");
        for r in rows {
            self.hud.cmd.message(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::super::App;

    /// P-H10: Help (and F1) lists the commands, each marked available or refused.
    #[test]
    fn help_lists_commands_and_f1_runs_it() {
        let mut a = app();
        typed(&mut a, "Help\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("Commands:"), "{t}");
        assert!(
            t.lines()
                .any(|l| l.trim_start().starts_with("Line ") && l.ends_with("available")),
            "{t}"
        );
        // Refusals are named -- when any is left (#1303 left none).
        assert_eq!(
            t.contains("refused: not built in the native host yet"),
            !crate::commands::NATIVE_HOST_REFUSED.is_empty(),
            "refusals are named"
        );
        assert!(!t.contains("Help: not implemented"), "{t}");
        let n = a.hud.cmd.transcript().len();
        a.shortcut("F1", 0).expect("F1 is an application shortcut");
        assert!(
            a.hud.cmd.transcript().len() > n + 10,
            "F1 runs Help: {}",
            last(&a)
        );
    }

    /// P-H2: OptionsExport writes the aliases as alias=macro lines; OptionsImport reads
    /// them back atomically (a bad line or a collision changes nothing).
    #[test]
    fn options_export_import_round_trip_aliases() {
        let dir = std::env::temp_dir().join(format!("nw-options-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("aliases.txt");
        std::fs::write(&good, "# mine\nzz=_Line\n\nqq=! _Circle\n").unwrap();
        let mut a = app();
        let n0 = a.runner.catalog().aliases().len();
        typed(&mut a, &format!("OptionsImport\n{}\n", good.display()));
        assert!(last(&a).contains("imported 2 alias(es)"), "{}", last(&a));
        assert_eq!(a.runner.catalog().aliases().len(), n0 + 2);
        // Re-importing collides: refused, nothing changes.
        typed(&mut a, &format!("OptionsImport\n{}\n", good.display()));
        assert!(last(&a).contains("import refused") && last(&a).contains("no aliases changed"));
        assert_eq!(a.runner.catalog().aliases().len(), n0 + 2);
        // A malformed line refuses the whole file (the good line is not added).
        let bad = dir.join("bad.txt");
        std::fs::write(&bad, "ww=_Line\nnot an alias\n").unwrap();
        typed(&mut a, &format!("OptionsImport\n{}\n", bad.display()));
        assert!(
            last(&a).contains("line 2: expected alias=macro"),
            "{}",
            last(&a)
        );
        assert!(a.runner.catalog().resolve_alias("ww").is_none());
        // Export via the prompt: every alias as alias=macro.
        let out = dir.join("out.txt");
        typed(&mut a, "OptionsExport\n");
        assert!(a.prompt().contains("Alias file path"), "{}", a.prompt());
        typed(&mut a, &format!("{}\n", out.display()));
        assert!(
            last(&a).contains(&format!("exported {} alias(es)", n0 + 2)),
            "{}",
            last(&a)
        );
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(
            text.contains("zz=_Line\n") && text.contains("qq=! _Circle\n"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P-H1: the Options window (Files > AutoSave): Esc changes nothing; invalid values
    /// are refused in the window; OK saves both fields to the preferences file and the
    /// running AutoSave settings; 0 minutes is off.
    #[test]
    fn options_window_saves_autosave_settings() {
        use narwhal_ui_core::routing::Key;
        let dir = std::env::temp_dir().join(format!("nw-options-dlg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        std::fs::write(&prefs, r#"{"theme":"dark","autosave_minutes":20}"#).unwrap();
        let mut a = app();
        a.load_prefs(prefs.clone());
        a.enable_chrome().unwrap();
        a.autosave_settings = Some(narwhal_host_document::autosave::AutosaveSettings {
            minutes: 20.0,
            folder: dir.clone(),
            keep: 10,
        });
        let before = std::fs::read_to_string(&prefs).unwrap();
        let clear = |a: &mut App| {
            for _ in 0..6 {
                a.key(Key::BackSpace, 0, "");
            }
        };
        typed(&mut a, "Options\n");
        assert_eq!(a.hud.dialog.as_ref().map(|d| d.heading()), Some("Options"));
        typed(&mut a, "\u{1b}");
        assert!(a.hud.dialog.is_none());
        assert_eq!(
            std::fs::read_to_string(&prefs).unwrap(),
            before,
            "Esc saves nothing"
        );
        typed(&mut a, "Options\n");
        clear(&mut a);
        typed(&mut a, "0\t");
        clear(&mut a);
        typed(&mut a, "0\n");
        assert!(
            a.hud.dialog.is_some(),
            "0 copies is refused; the window stays"
        );
        clear(&mut a);
        typed(&mut a, "3\n");
        assert!(a.hud.dialog.is_none());
        assert!(last(&a).contains("AutoSave off, keeping 3"), "{}", last(&a));
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&prefs).unwrap()).unwrap();
        assert_eq!(
            (v["autosave_minutes"].as_i64(), v["autosave_keep"].as_i64()),
            (Some(0), Some(3))
        );
        assert_eq!(v["theme"], "dark");
        let s = a.autosave_settings.as_ref().unwrap();
        assert_eq!((s.minutes, s.keep), (0.0, 3));
        // The next session's AutoSave reads them back.
        let r =
            narwhal_host_document::autosave::AutosaveSettings::resolve(Some(&prefs), &dir, None);
        assert_eq!((r.minutes, r.keep), (0.0, 3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #1815: with nothing saved the layout is compact with names on hover, both with
    /// no preferences file and with one that has other keys; each saved key wins on
    /// its own.
    #[test]
    fn the_default_layout_is_compact_with_hover_labels() {
        let dir = std::env::temp_dir().join(format!("nw-layout-default-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let layout = |a: &crate::app::App| {
            (
                a.hud.chrome_state.compact,
                a.hud.chrome_state.toolbar_labels,
            )
        };
        assert_eq!(layout(&app()), (true, false), "no preferences path");
        for (i, (saved, want)) in [
            (None, (true, false)),
            (Some(r#"{"theme":"dark"}"#), (true, false)),
            (Some(r#"{"compact_layout":false}"#), (false, false)),
            (Some(r#"{"toolbar_labels":true}"#), (true, true)),
            (
                Some(r#"{"compact_layout":false,"toolbar_labels":true}"#),
                (false, true),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            // One file per case: a dropped App flushes its preferences on a writer
            // thread, which could overwrite a shared file after the next case wrote it.
            let prefs = dir.join(format!("prefs-{i}.json"));
            let _ = std::fs::remove_file(&prefs);
            if let Some(text) = saved {
                std::fs::write(&prefs, text).unwrap();
            }
            assert_eq!(crate::prefs::layout_preset(&prefs), want, "{saved:?}");
            let mut a = app();
            a.load_prefs(prefs.clone());
            assert_eq!(layout(&a), want, "{saved:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #1815: the Options window's Appearance check boxes switch back to the standard
    /// layout with labels (the viewports give the strip its height again); both are
    /// saved (other keys kept) and a restart restores them.
    #[test]
    fn the_layout_preset_is_chosen_in_options_and_remembered() {
        use narwhal_host_chrome::panels::options_dialog::OptionsHit;
        use narwhal_host_chrome::Dialog;
        let dir = std::env::temp_dir().join(format!("nw-layout-pref-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs = dir.join("prefs.json");
        std::fs::write(&prefs, r#"{"theme":"dark"}"#).unwrap();
        let mut a = app();
        a.load_prefs(prefs.clone());
        assert!(a.hud.chrome_state.compact && !a.hud.chrome_state.toolbar_labels);
        a.enable_chrome().unwrap();
        a.resize(1280, 800);
        let before = narwhal_host_chrome::Chrome::regions_state(1280, 800, &a.hud.chrome_state);
        typed(&mut a, "Options\n");
        for part in [OptionsHit::Compact, OptionsHit::Labels] {
            let (bx, h) = match &a.hud.dialog {
                Some(Dialog::Options(o)) => (o.rect_of(part).expect("painted"), a.height as f64),
                other => panic!("{other:?}"),
            };
            a.click((bx[0] + bx[2]) / 2.0, h - (bx[1] + bx[3]) / 2.0);
        }
        assert!(matches!(&a.hud.dialog, Some(Dialog::Options(o)) if !o.compact && o.labels));
        typed(&mut a, "\n");
        assert!(a.hud.dialog.is_none());
        assert!(!a.hud.chrome_state.compact && a.hud.chrome_state.toolbar_labels);
        let after = narwhal_host_chrome::Chrome::regions_state(1280, 800, &a.hud.chrome_state);
        assert!(
            after.viewport[3] < before.viewport[3] - 30.0,
            "{before:?} {after:?}"
        );
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&prefs).unwrap()).unwrap();
        assert_eq!(v["compact_layout"], false);
        assert_eq!(v["toolbar_labels"], true);
        assert_eq!(v["theme"], "dark", "other keys kept");
        let mut b = app();
        b.load_prefs(prefs.clone());
        assert!(!b.hud.chrome_state.compact && b.hud.chrome_state.toolbar_labels);
        b.enable_chrome().unwrap();
        typed(&mut b, "Options\n");
        assert!(
            matches!(&b.hud.dialog, Some(Dialog::Options(o)) if !o.compact && o.labels),
            "the window shows the saved preset"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
