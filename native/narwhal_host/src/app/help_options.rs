// SPDX-License-Identifier: GPL-3.0-or-later
//! Help (F1) and OptionsImport / OptionsExport, as the Python app's commands:
//!
//! * `Help` lists the commands (Python `HelpCmd`: "Commands:" then one per line). The
//!   native catalog carries no descriptions, so each row says whether the native host
//!   runs it or refuses it by name (rule 4: never a description it does not have).
//! * `OptionsImport` / `OptionsExport` move the command ALIASES as `alias=macro` text
//!   (Python `OptionsImportCmd` / `OptionsExportCmd`, Alias scope only -- other
//!   options are not imported or exported, and the message says so). Import is atomic:
//!   every line is checked first; a malformed line or a collision changes nothing.

use super::{App, Changed};

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// `alias_table.AliasTable.import_text` on a copy of the catalog: Ok(names added) or
/// Err(the problems, nothing changed).
fn import_aliases(
    catalog: &mut narwhal_command_core::catalog::Catalog,
    text: &str,
) -> Result<Vec<String>, Vec<String>> {
    let mut trial = catalog.clone();
    let (mut added, mut problems) = (Vec::new(), Vec::new());
    for (k, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, macro_text)) = raw.split_once('=') else {
            problems.push(format!("line {}: expected alias=macro", k + 1));
            continue;
        };
        match trial.add_alias(name.trim(), macro_text.trim()) {
            Ok(a) => added.push(a.name.clone()),
            Err(e) => {
                use narwhal_command_core::catalog::CatalogError as E;
                // The Python messages (alias_table._parse_entry / import_text).
                let why = match e {
                    E::MalformedAliasName(n) => format!("malformed alias name: {n:?}"),
                    E::MalformedMacro(n) => format!("malformed macro for alias {n:?}"),
                    E::AliasCollision(n) => format!("alias collision: {n:?}"),
                };
                problems.push(format!("line {}: {why}", k + 1))
            }
        }
    }
    if problems.is_empty() {
        *catalog = trial;
        Ok(added)
    } else {
        Err(problems)
    }
}

impl App {
    /// Help / OptionsImport / OptionsExport typed (with or without the path).
    pub(super) fn help_options_command(&mut self, line: &str) -> Option<Changed> {
        let mut words = line.trim().splitn(2, char::is_whitespace);
        let word = words.next()?.trim_start_matches(['_', '-', '!']);
        let rest = words.next().unwrap_or("").trim();
        if word.eq_ignore_ascii_case("Options") {
            self.hud.cmd.set_last("Options");
            return Some(self.options_open());
        }
        if word.eq_ignore_ascii_case("Help") {
            self.hud.cmd.set_last("Help");
            self.help_list();
            return Some(quiet());
        }
        let which = if word.eq_ignore_ascii_case("OptionsImport") {
            "OptionsImport"
        } else if word.eq_ignore_ascii_case("OptionsExport") {
            "OptionsExport"
        } else {
            return None;
        };
        self.hud.cmd.set_last(which);
        if rest.is_empty() {
            self.prop_prompt = Some(which);
            self.hud.cmd.message(format!("{which}: Alias file path:"));
            self.sync();
            return Some(quiet());
        }
        Some(self.options_transfer(which, rest))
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
        self.open_dialog(
            narwhal_host_chrome::Dialog::Options(
                narwhal_host_chrome::panels::options_dialog::OptionsDialog::new(
                    minutes, keep, note,
                ),
            ),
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

    /// The answer to the path prompt (empty: cancelled).
    pub(super) fn options_transfer(&mut self, which: &'static str, path: &str) -> Changed {
        let path = path.trim().trim_matches('"');
        if path.is_empty() {
            self.hud.cmd.message(format!("{which}: cancelled"));
            return quiet();
        }
        let expanded = match path.strip_prefix("~/") {
            Some(p) => std::env::var_os("HOME").map_or_else(
                || std::path::PathBuf::from(path),
                |h| std::path::Path::new(&h).join(p),
            ),
            None => std::path::PathBuf::from(path),
        };
        let path = std::path::absolute(&expanded).unwrap_or(expanded);
        let shown = path.display();
        let msg = if which == "OptionsExport" {
            let text: String = self
                .runner
                .catalog()
                .aliases()
                .iter()
                .map(|a| format!("{}={}\n", a.name, a.macro_text))
                .collect();
            let n = self.runner.catalog().aliases().len();
            match std::fs::write(&path, text) {
                Ok(()) => format!(
                    "Alias scope: exported {n} alias(es) to {shown}; \
                     other reference application options are not exported"
                ),
                Err(e) => format!(
                    "Alias scope: could not export {shown}: {e}; \
                     other reference application options are not exported"
                ),
            }
        } else {
            match std::fs::read_to_string(&path) {
                Err(e) => format!(
                    "Alias scope: could not import {shown}: {e}; no aliases changed; \
                     other reference application options are not imported"
                ),
                Ok(text) => match import_aliases(self.runner.catalog_mut(), &text) {
                    Ok(added) => format!(
                        "Alias scope: imported {} alias(es) from {shown}; \
                         other reference application options are not imported",
                        added.len()
                    ),
                    Err(p) => format!(
                        "Alias scope: import refused for {shown}: {}; no aliases changed; \
                         other reference application options are not imported",
                        p.join("; ")
                    ),
                },
            }
        };
        self.hud.cmd.message(msg);
        quiet()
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
        assert!(
            t.contains("refused: not built in the native host yet"),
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
        typed(&mut a, &format!("OptionsImport {}\n", good.display()));
        assert!(last(&a).contains("imported 2 alias(es)"), "{}", last(&a));
        assert_eq!(a.runner.catalog().aliases().len(), n0 + 2);
        // Re-importing collides: refused, nothing changes.
        typed(&mut a, &format!("OptionsImport {}\n", good.display()));
        assert!(last(&a).contains("import refused") && last(&a).contains("no aliases changed"));
        assert_eq!(a.runner.catalog().aliases().len(), n0 + 2);
        // A malformed line refuses the whole file (the good line is not added).
        let bad = dir.join("bad.txt");
        std::fs::write(&bad, "ww=_Line\nnot an alias\n").unwrap();
        typed(&mut a, &format!("OptionsImport {}\n", bad.display()));
        assert!(
            last(&a).contains("line 2: expected alias=macro"),
            "{}",
            last(&a)
        );
        assert!(a.runner.catalog().resolve_alias("ww").is_none());
        // Export via the prompt: every alias as alias=macro.
        let out = dir.join("out.txt");
        typed(&mut a, "OptionsExport\n");
        assert!(last(&a).contains("Alias file path"), "{}", last(&a));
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
}
