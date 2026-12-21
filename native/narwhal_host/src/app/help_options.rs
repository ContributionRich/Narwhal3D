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
            Some(p) => std::env::var_os("HOME")
                .map_or_else(|| std::path::PathBuf::from(path), |h| std::path::Path::new(&h).join(p)),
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

    /// P-H10: Help (and F1) lists the commands, each marked available or refused.
    #[test]
    fn help_lists_commands_and_f1_runs_it() {
        let mut a = app();
        typed(&mut a, "Help\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains("Commands:"), "{t}");
        assert!(t.lines().any(|l| l.trim_start().starts_with("Line ") && l.ends_with("available")), "{t}");
        assert!(t.contains("refused: not built in the native host yet"), "refusals are named");
        assert!(!t.contains("Help: not implemented"), "{t}");
        let n = a.hud.cmd.transcript().len();
        a.shortcut("F1", 0).expect("F1 is an application shortcut");
        assert!(a.hud.cmd.transcript().len() > n + 10, "F1 runs Help: {}", last(&a));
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
        assert!(last(&a).contains("line 2: expected alias=macro"), "{}", last(&a));
        assert!(a.runner.catalog().resolve_alias("ww").is_none());
        // Export via the prompt: every alias as alias=macro.
        let out = dir.join("out.txt");
        typed(&mut a, "OptionsExport\n");
        assert!(last(&a).contains("Alias file path"), "{}", last(&a));
        typed(&mut a, &format!("{}\n", out.display()));
        assert!(last(&a).contains(&format!("exported {} alias(es)", n0 + 2)), "{}", last(&a));
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("zz=_Line\n") && text.contains("qq=! _Circle\n"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
