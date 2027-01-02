// SPDX-License-Identifier: GPL-3.0-or-later
//! Audit3dmFile: a report on a .3dm file that is not opened: its versions, units, tables,
//! objects by kind, and every read, framing and checksum error with its place in the file
//! (`narwhal_pure_core::audit_3dm`, #968). `Audit <path>` is the other check: it opens the
//! file and looks at the objects in it.
//!
//! OURS: the prompt text; the options last for the session; at most [`MAX_SHOWN`] errors are
//! listed, then how many more there are.
use super::file_dialogs::FileRequest;
use super::nzcmds::user_path;
use super::{App, Chosen};
use narwhal_command_core::protocol::{OptionKind, OptionSpec, Value};
use narwhal_pure_core::audit_3dm::{audit_3dm_bytes_with_options, AuditOptions, MAX_ARCHIVE_BYTES};
use std::io::Read as _;
use std::path::{Path, PathBuf};

pub(super) const NAME: &str = "Audit3dmFile";
pub(super) const PROMPT: &str = ".3dm file to audit, or Enter to choose:";
/// The command line keeps 500 lines.
const MAX_SHOWN: usize = 100;

pub(super) fn option_specs(o: &AuditOptions) -> Vec<OptionSpec> {
    [
        ("VerifyCRC", o.verify_crc),
        ("IncludeEmptyTables", o.include_empty_tables),
        ("IncludeObjectBreakdown", o.include_object_breakdown),
    ]
    .into_iter()
    .map(|(name, on)| OptionSpec {
        name: name.into(),
        kind: OptionKind::Toggle,
        default: Some(Value::Bool(on)),
    })
    .collect()
}

/// The report's lines, or why `path` cannot be audited. `limit`: the largest file, in bytes.
fn report(path: &Path, o: AuditOptions, limit: usize) -> Result<Vec<String>, String> {
    let shown = path.display();
    if !(path.extension()).is_some_and(|e| e.eq_ignore_ascii_case("3dm")) {
        return Err(format!("{shown} is not a .3dm file"));
    }
    let cannot = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => format!("no such file: {shown}"),
        _ => format!("cannot read {shown}: {e}"),
    };
    let meta = std::fs::metadata(path).map_err(cannot)?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(cannot)?;
    if bytes.len() > limit {
        return Err(format!(
            "{shown} is too large: {} bytes, and at most {limit} can be audited",
            meta.len()
        ));
    }
    let mut r = audit_3dm_bytes_with_options(&bytes, o);
    let found = r.errors.len() + r.omitted_errors;
    r.omitted_errors += r.errors.len().saturating_sub(MAX_SHOWN);
    r.errors.truncate(MAX_SHOWN);
    let more = r.omitted_errors;
    let mut lines = vec![if found == 0 {
        format!("{NAME}: {shown}: no errors found")
    } else {
        format!("{NAME}: {shown}: {found} error(s) found")
    }];
    lines.extend(
        r.format_summary(o)
            .lines()
            .skip(1)
            .filter(|l| !l.contains("additional error(s) omitted"))
            .map(str::to_string),
    );
    if more > 0 {
        lines.push(format!("  ... and {more} more error(s)"));
    }
    Ok(lines)
}

impl App {
    /// Enter at the prompt: the chooser's file (`None`: cancelled).
    pub(super) fn audit_3dm_choose(&mut self) -> Result<Option<PathBuf>, String> {
        if !self.dialogs {
            return Err("type the file name".into());
        }
        let request = FileRequest {
            title: "Audit 3DM File".into(),
            open: true,
            filters: vec![("3DM Models".into(), vec!["3dm".into()])],
            start_dir: super::file_dialogs::start_dir(self.doc_file().as_deref()),
            file_name: None,
        };
        match self.choose_full(request) {
            Chosen::Path(p) => Ok(Some(p)),
            Chosen::Cancelled => Ok(None),
            Chosen::Unavailable => Err("type the file name".into()),
        }
    }

    /// Option `name` was set at the prompt; it is kept for the session.
    pub(super) fn audit_3dm_option_set(&mut self, name: &str, value: &Value) {
        let Value::Bool(on) = *value else { return };
        match name {
            "VerifyCRC" => self.audit_3dm.verify_crc = on,
            "IncludeEmptyTables" => self.audit_3dm.include_empty_tables = on,
            _ => self.audit_3dm.include_object_breakdown = on,
        }
    }

    pub(super) fn audit_3dm_typed(&mut self, text: &str) -> Result<String, String> {
        self.audit_3dm_run(&user_path(text))
    }

    /// Prints the report but its last line, which is returned. Nothing else changes.
    pub(super) fn audit_3dm_run(&mut self, path: &Path) -> Result<String, String> {
        let mut lines = report(path, self.audit_3dm, MAX_ARCHIVE_BYTES)?;
        let last = lines.pop().unwrap_or_default();
        for line in lines {
            self.hud.cmd.message(line);
        }
        Ok(last)
    }
}

#[cfg(test)]
mod tests {
    use super::super::file_dialogs::tests::{chooser_app, scratch};
    use super::super::tests::{app, last, typed};
    use super::*;
    use crate::app::Key;

    /// What the command said for `file`, line by line.
    fn said(a: &mut App, file: &Path) -> Vec<String> {
        typed(a, &format!("Audit3dmFile\n{}\n", file.display()));
        let t = a.hud.cmd.transcript();
        let at = t.iter().rposition(|l| l == "> Audit3dmFile").unwrap();
        t[at..].to_vec()
    }

    fn has(lines: &[String], text: &str) -> bool {
        lines.iter().any(|l| l.contains(text))
    }

    /// A line, a point and a mesh box, exported.
    fn sample(a: &mut App, file: &Path) {
        typed(a, "Line\n0,0,0\n5,0,0\nPoint\n1,1,1\n");
        typed(a, "MeshBox\n0,0,0\n2,3,0\n4\n1\n1\n1\nSelAll\n");
        typed(a, &format!("Export {}\n", file.display()));
        assert!(file.exists(), "{}", last(a));
    }

    #[test]
    fn it_is_in_the_tables_and_enabled_on_the_tools_menu() {
        use narwhal_host_chrome::content::MenuRow;
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
        assert!(crate::help_lines::help_line(NAME).is_some());
        fn find(rows: &[MenuRow], out: &mut Vec<bool>) {
            for r in rows {
                match r {
                    MenuRow::Item {
                        command: Some(c),
                        enabled,
                        ..
                    } if c == "audit3dmfile" => out.push(*enabled),
                    MenuRow::Submenu { rows, .. } => find(rows, out),
                    _ => {}
                }
            }
        }
        let mut a = app();
        a.enable_chrome().unwrap();
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        let (_, rows) = menus
            .iter()
            .find(|(n, _)| n.trim_start_matches('&') == "Tools")
            .unwrap();
        let mut found = Vec::new();
        find(rows, &mut found);
        assert_eq!(found, [true]);
    }

    #[test]
    fn a_healthy_file_is_reported_and_nothing_is_opened() {
        let d = scratch("audit3dm");
        let file = d.join("good.3dm");
        let mut a = app();
        sample(&mut a, &file);
        let state = |a: &App| {
            let d = &a.history.authority.as_ref().unwrap().doc;
            (
                d.undo_count(),
                d.edit_state(),
                d.is_modified(),
                a.scene.selected.clone(),
            )
        };
        let before = state(&a);
        let t = said(&mut a, &file);
        assert!(has(&t, "good.3dm: no errors found"), "{t:#?}");
        assert!(
            has(&t, "Version: ") && has(&t, "Units: Millimeters"),
            "{t:#?}"
        );
        assert!(has(&t, "Objects (total 3):"), "{t:#?}");
        for kind in ["Point: 1", "Curve: 1", "Mesh: 1", "Brep: 0"] {
            assert!(has(&t, kind), "{kind}: {t:#?}");
        }
        assert!(has(&t, "Errors: 0"), "{t:#?}");
        assert_eq!(state(&a), before);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_cut_off_and_a_damaged_file_name_the_place() {
        let d = scratch("audit3dm-bad");
        let file = d.join("good.3dm");
        let mut a = app();
        sample(&mut a, &file);
        let good = std::fs::read(&file).unwrap();

        let cut = d.join("cut.3dm");
        std::fs::write(&cut, &good[..good.len() / 2]).unwrap();
        let t = said(&mut a, &cut);
        assert!(
            has(&t, "error(s) found") && has(&t, "  - offset "),
            "{t:#?}"
        );

        // One byte of the line's own data: found by the checksum, and only by it.
        let five = 5.0f64.to_le_bytes();
        let at = (0..good.len() - 8)
            .rev()
            .find(|&i| good[i..i + 8] == five)
            .unwrap();
        let mut bytes = good.clone();
        bytes[at] ^= 1;
        let bad = d.join("bad.3dm");
        std::fs::write(&bad, &bytes).unwrap();
        let t = said(&mut a, &bad);
        assert!(has(&t, "bad.3dm: 1 error(s) found"), "{t:#?}");
        assert!(
            t.iter()
                .any(|l| l.contains("offset") && l.to_lowercase().contains("crc")),
            "{t:#?}"
        );
        typed(&mut a, "Audit3dmFile\nVerifyCRC=No\n");
        a.key(Key::Esc, 0, "");
        let t = said(&mut a, &bad);
        assert!(
            has(&t, "bad.3dm: no errors found"),
            "the option lasts: {t:#?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Every object's data damaged: the first hundred errors are listed, all are counted.
    #[test]
    fn a_long_list_of_errors_is_cut_and_says_how_many_more() {
        let d = scratch("audit3dm-many");
        let file = d.join("many.3dm");
        let mut a = app();
        for i in 0..104 {
            typed(&mut a, &format!("Point\n{i},7.5,0\n"));
        }
        typed(&mut a, &format!("SelAll\nExport {}\n", file.display()));
        let mut bytes = std::fs::read(&file).unwrap();
        let y = 7.5f64.to_le_bytes();
        let at: Vec<usize> = (0..bytes.len() - 8)
            .filter(|&i| bytes[i..i + 8] == y)
            .collect();
        for i in &at {
            bytes[*i] ^= 1;
        }
        std::fs::write(&file, &bytes).unwrap();
        let t = said(&mut a, &file);
        assert!(
            has(&t, "many.3dm: 104 error(s) found"),
            "{} places: {t:#?}",
            at.len()
        );
        assert!(has(&t, "Errors (104):"), "{t:#?}");
        assert_eq!(
            t.iter().filter(|l| l.starts_with("  - offset ")).count(),
            100
        );
        assert_eq!(last(&a), "  ... and 4 more error(s)");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_options_shorten_the_report() {
        let d = scratch("audit3dm-options");
        let file = d.join("good.3dm");
        let mut a = app();
        sample(&mut a, &file);
        typed(&mut a, "Audit3dmFile\n");
        assert_eq!(
            a.prompt(),
            ".3dm file to audit, or Enter to choose ( VerifyCRC=Yes  IncludeEmptyTables=Yes  \
             IncludeObjectBreakdown=Yes ):"
        );
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "Audit3dmFile cancelled");
        let t = said(&mut a, &file);
        assert!(has(&t, ": 0 record(s)") && has(&t, "Curve: 1"), "{t:#?}");
        typed(&mut a, "Audit3dmFile\nIncludeEmptyTables=No\n");
        a.key(Key::Esc, 0, "");
        let t = said(&mut a, &file);
        assert!(!has(&t, ": 0 record(s)") && has(&t, "Curve: 1"), "{t:#?}");
        typed(&mut a, "Audit3dmFile\nIncludeObjectBreakdown\n");
        a.key(Key::Esc, 0, "");
        let t = said(&mut a, &file);
        assert!(
            !has(&t, "Curve: 1") && has(&t, "Objects (total 3):"),
            "{t:#?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_cannot_be_audited_is_refused_by_name() {
        let d = scratch("audit3dm-refused");
        let mut a = app();
        let t = said(&mut a, &d.join("none.3dm"));
        assert!(has(&t, "Audit3dmFile: no such file: "), "{t:#?}");
        std::fs::write(d.join("a.step"), b"x").unwrap();
        let t = said(&mut a, &d.join("a.step"));
        assert!(has(&t, "a.step is not a .3dm file"), "{t:#?}");
        std::fs::create_dir(d.join("folder.3dm")).unwrap();
        let t = said(&mut a, &d.join("folder.3dm"));
        assert!(has(&t, "folder.3dm is not a file"), "{t:#?}");
        // Not an archive at all, and an empty one: errors of the report.
        for (name, bytes) in [
            ("text.3dm", &b"hello, this is no model"[..]),
            ("empty.3dm", b""),
        ] {
            std::fs::write(d.join(name), bytes).unwrap();
            let t = said(&mut a, &d.join(name));
            assert!(has(&t, &format!("{name}: 1 error(s) found")), "{t:#?}");
        }
        let big = d.join("big.3dm");
        std::fs::write(&big, [0u8; 11]).unwrap();
        let e = report(&big, AuditOptions::default(), 10).unwrap_err();
        assert!(
            e.ends_with("is too large: 11 bytes, and at most 10 can be audited"),
            "{e}"
        );
        assert!(report(&big, AuditOptions::default(), 11).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn enter_opens_the_chooser() {
        let d = scratch("audit3dm-choose");
        let file = d.join("good.3dm");
        let (mut a, asked) = chooser_app(vec![Some(file.clone()), None]);
        sample(&mut a, &file);
        typed(&mut a, "Audit3dmFile\n\n");
        assert!(a
            .hud
            .cmd
            .transcript()
            .iter()
            .any(|l| l.contains("no errors found")));
        typed(&mut a, "Audit3dmFile\n\n");
        assert_eq!(last(&a), "Audit3dmFile cancelled");
        let r = asked.borrow();
        assert_eq!(r.len(), 2);
        assert!(r[0].open);
        assert_eq!(r[0].filters[0].1, ["3dm"]);
        let mut b = app();
        typed(&mut b, "Audit3dmFile\n\n");
        assert_eq!(last(&b), "Audit3dmFile: type the file name");
        assert!(b.prompt().starts_with(".3dm file to audit"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
