// SPDX-License-Identifier: GPL-3.0-or-later
//! IGESExport (#969): the selected objects as one IGES file (`Document::export_iges`). One
//! prompt takes the options and the file; the options last for the session and also apply to
//! `Export <path>.igs`. OURS: the prompt texts and option names.
use super::file_dialogs::FileRequest;
use super::nzcmds::user_path;
use super::{App, Chosen};
use narwhal_command_core::protocol::{OptionKind, OptionSpec, Protocol, Value};
use narwhal_host_document as hd;
use std::path::{Path, PathBuf};

pub(super) const NAME: &str = "IGESExport";
pub(super) const PROMPT: &str = "IGES file name, or Enter to choose:";
const FROM_MODEL: &str = "Model";
const NO_LIMIT: &str = "None";
/// Index: the ON unit system.
const UNITS: [&str; 11] = [
    FROM_MODEL,
    "Microns",
    "Millimeters",
    "Centimeters",
    "Meters",
    "Kilometers",
    "Microinches",
    "Mils",
    "Inches",
    "Feet",
    "Miles",
];

pub(super) fn is_iges(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["igs", "iges"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// The option values `o` shows, in prompt order.
fn values(o: &hd::IgesOptions) -> [(&'static str, String); 8] {
    let pick = |on: bool, yes: &str, no: &str| if on { yes } else { no }.to_string();
    [
        ("Type", pick(o.solids, "Solids", "Surfaces")),
        ("Units", UNITS[o.units.unwrap_or(0) as usize].to_string()),
        (
            "Tolerance",
            o.tolerance
                .map_or_else(|| FROM_MODEL.into(), |t| t.to_string()),
        ),
        ("Author", o.author.clone()),
        ("Organization", o.organization.clone()),
        ("ColorFrom", pick(o.object_colors, "Object", "Layer")),
        (
            "MaxDegree",
            o.max_degree
                .map_or_else(|| NO_LIMIT.into(), |d| d.to_string()),
        ),
        ("LineEnding", pick(o.crlf, "CRLF", "LF")),
    ]
}

pub(super) fn option_specs(o: &hd::IgesOptions) -> Vec<OptionSpec> {
    values(o)
        .into_iter()
        .map(|(name, value)| {
            let choices: &[&str] = match name {
                "Type" => &["Solids", "Surfaces"],
                "Units" => &UNITS,
                "ColorFrom" => &["Object", "Layer"],
                "LineEnding" => &["LF", "CRLF"],
                _ => &[],
            };
            OptionSpec {
                name: name.into(),
                kind: if choices.is_empty() {
                    OptionKind::TextValue
                } else {
                    OptionKind::Enum(choices.iter().map(|c| c.to_string()).collect())
                },
                default: Some(Value::Text(value)),
            }
        })
        .collect()
}

/// `o` with option `name` set to the typed `text`.
fn with_option(o: &hd::IgesOptions, name: &str, text: &str) -> Result<hd::IgesOptions, String> {
    let mut o = o.clone();
    let plain = || {
        if text.len() <= 120 && text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            Ok(text.to_string())
        } else {
            Err(format!(
                "{name} must be plain ASCII text of at most 120 characters"
            ))
        }
    };
    match name {
        "Type" => o.solids = text == "Solids",
        "Units" => {
            o.units = UNITS
                .iter()
                .position(|u| *u == text)
                .filter(|u| *u > 0)
                .map(|u| u as u32);
        }
        "Tolerance" if text.eq_ignore_ascii_case(FROM_MODEL) => o.tolerance = None,
        "Tolerance" => {
            o.tolerance = Some(
                text.parse()
                    .ok()
                    .filter(|t: &f64| t.is_finite() && *t > 0.0)
                    .ok_or("Tolerance must be Model or a number above 0")?,
            );
        }
        "Author" => o.author = plain()?,
        "Organization" => o.organization = plain()?,
        "ColorFrom" => o.object_colors = text == "Object",
        "MaxDegree" if text.eq_ignore_ascii_case(NO_LIMIT) => o.max_degree = None,
        "MaxDegree" => {
            o.max_degree = Some(
                text.parse()
                    .ok()
                    .filter(|d| (1..=25).contains(d))
                    .ok_or("MaxDegree must be None or a whole number from 1 to 25")?,
            );
        }
        _ => o.crlf = text == "CRLF",
    }
    Ok(o)
}

impl App {
    /// Option `name` was set at the prompt: it is kept for the session, or the value before
    /// it comes back with the reason.
    pub(super) fn iges_option_set(
        &mut self,
        proto: &mut Protocol,
        name: &str,
        value: &Value,
    ) -> Option<String> {
        let Value::Text(text) = value else {
            return None;
        };
        let refused = match with_option(&self.iges, name, text) {
            Ok(o) => {
                self.iges = o;
                None
            }
            Err(e) => Some(e),
        };
        for (name, value) in values(&self.iges) {
            proto.set_option_value(name, Value::Text(value));
        }
        refused
    }

    /// Enter at the prompt: the chooser's file (`None`: cancelled).
    pub(super) fn iges_choose(&mut self) -> Result<Option<PathBuf>, String> {
        let start = self
            .command_request("export")
            .expect("Export has a chooser");
        let request = FileRequest {
            title: NAME.into(),
            filters: vec![("IGES".into(), vec!["igs".into(), "iges".into()])],
            file_name: start
                .file_name
                .map(|n| Path::new(&n).with_extension("igs").display().to_string()),
            ..start
        };
        if !self.dialogs {
            return Err("type the file name".into());
        }
        match self.choose_full(request) {
            Chosen::Path(p) => Ok(Some(p)),
            Chosen::Cancelled => Ok(None),
            Chosen::Unavailable => Err("type the file name".into()),
        }
    }

    pub(super) fn iges_write_typed(&self, text: &str) -> Result<String, String> {
        let mut path = user_path(text);
        if path.extension().is_none() {
            path.set_extension("igs");
        }
        if !is_iges(&path) {
            return Err("the file name must end in .igs or .iges".into());
        }
        self.iges_write(&path)
    }

    /// Writes the selected objects with the session's options. The document is not changed.
    pub(super) fn iges_write(&self, path: &Path) -> Result<String, String> {
        let ids: Vec<hd::Id> = (self.scene.selected.iter())
            .filter_map(|&k| self.scene.doc.objects.get(k as usize))
            .map(|o| hd::Id(o.id))
            .collect();
        if ids.is_empty() {
            return Err("select objects first".into());
        }
        let a = self.history.authority.as_ref().ok_or("no document")?;
        a.doc
            .export_iges(&ids, path, &self.iges)
            .map_err(|e| e.message().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::super::file_dialogs::tests::{chooser_app, scratch};
    use super::super::tests::{app, last, typed};
    use super::*;
    use crate::app::Key;

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    /// The geometry kernel is not linked in every build: a kernel test skips without it.
    fn linked() -> bool {
        let required = std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_some();
        assert!(hd::geometry_core_available() || !required);
        hd::geometry_core_available()
    }

    fn count(text: &str, kind: u32) -> usize {
        text.lines()
            .filter(|l| l.as_bytes().get(72) == Some(&b'D'))
            .step_by(2)
            .filter(|l| l[..8].trim().parse() == Ok(kind))
            .count()
    }

    #[test]
    fn iges_export_is_in_the_command_tables() {
        for table in [
            crate::app::HOST_RUN_COMMANDS.contains(&NAME),
            crate::app::HOST_DISPATCH_KEYS.contains(&NAME.to_lowercase().as_str()),
        ] {
            assert!(table);
        }
    }

    #[test]
    fn the_box_and_the_curve_are_written_with_the_options() {
        if !linked() {
            return;
        }
        let d = scratch("iges");
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,4,0\n4\nLine\n9,0,0\n9,5,0\n");
        typed(&mut a, "SelNone\nIGESExport\n");
        assert_eq!(a.prompt(), "Select objects to export to IGES:");
        typed(&mut a, "SelAll\n");
        a.key(Key::Esc, 0, "");
        typed(&mut a, "SelAll\n");
        let steps = doc(&a).undo_count();
        let before: Vec<std::sync::Arc<[u8]>> = (doc(&a).objects())
            .map(|o| doc(&a).geometry_archive(o.id).unwrap())
            .collect();
        typed(&mut a, "IGESExport\n");
        assert_eq!(
            a.prompt(),
            "IGES file name, or Enter to choose ( Type=Solids  Units=Model  Tolerance=Model  \
             Author=  Organization=  ColorFrom=Object  MaxDegree=None  LineEnding=LF ):"
        );
        let file = d.join("solid.igs");
        typed(&mut a, &format!("{}\n", file.display()));
        assert!(last(&a).starts_with("Exported 2 object(s)"), "{}", last(&a));
        let text = std::fs::read_to_string(&file).unwrap();
        let n = |k| count(&text, k);
        assert_eq!((n(186), n(510), n(190), n(144)), (1, 6, 6, 0));

        typed(
            &mut a,
            "IGESExport\nType=Surfaces\nUnits=Inches\nAuthor=A. Maker\n",
        );
        typed(&mut a, "LineEnding=CRLF\n");
        let file = d.join("faces");
        typed(&mut a, &format!("{}\n", file.display()));
        let text = std::fs::read_to_string(file.with_extension("igs")).unwrap();
        assert!(text.contains("8HA. Maker") && text.contains("4HINCH"));
        assert_eq!(text.matches("\r\n").count(), text.matches('\n').count());
        let n = |k| count(&text, k);
        assert_eq!((n(186), n(144)), (0, 6));
        // The options last, for Export too.
        let file = d.join("again.IGES");
        typed(&mut a, &format!("Export {}\n", file.display()));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("8HA. Maker") && count(&text, 144) == 6);
        // Nothing in the document changed.
        assert_eq!(doc(&a).undo_count(), steps);
        let after: Vec<std::sync::Arc<[u8]>> = (doc(&a).objects())
            .map(|o| doc(&a).geometry_archive(o.id).unwrap())
            .collect();
        assert_eq!(after, before);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cancel_changes_nothing_and_the_options_stay() {
        let (mut a, asked) = chooser_app(vec![None]);
        typed(&mut a, "Line\n0,0,0\n5,0,0\nSelNone\n");
        let steps = doc(&a).undo_count();
        typed(&mut a, "IGESExport\n");
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "IGESExport cancelled");
        typed(&mut a, "SelAll\nIGESExport\nMaxDegree=3\nColorFrom=Layer\n");
        // Esc in an option's own prompt too.
        typed(&mut a, "Tolerance\n");
        assert_eq!(a.prompt(), "Tolerance <Model>:");
        a.key(Key::Esc, 0, "");
        assert_eq!(a.prompt(), "Command:");
        assert_eq!(last(&a), "IGESExport cancelled");
        typed(&mut a, "IGESExport\n");
        assert!(a.prompt().contains("ColorFrom=Layer  MaxDegree=3"));
        typed(&mut a, "\n");
        assert_eq!(last(&a), "IGESExport cancelled", "the chooser's Cancel");
        let r = asked.borrow();
        assert_eq!(r.len(), 1);
        assert!(!r[0].open);
        assert_eq!(r[0].filters[0].1, ["igs", "iges"]);
        assert_eq!(r[0].file_name.as_deref(), Some("Untitled.igs"));
        assert_eq!(doc(&a).undo_count(), steps);
        assert_eq!(a.scene.selected, vec![0]);
    }

    #[test]
    fn bad_values_are_refused_and_the_old_ones_stay() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\nSelAll\nIGESExport\n");
        for (line, said) in [
            ("Tolerance=0", "Tolerance must be Model or a number above 0"),
            ("Tolerance=x", "Tolerance must be Model or a number above 0"),
            (
                "MaxDegree=2.5",
                "MaxDegree must be None or a whole number from 1 to 25",
            ),
            (
                "Author=J\u{f6}rg",
                "Author must be plain ASCII text of at most 120 characters",
            ),
        ] {
            typed(&mut a, &format!("{line}\n"));
            assert_eq!(last(&a), said, "{line}");
            assert_eq!(a.iges, hd::IgesOptions::default(), "{line}");
        }
        assert!(a.prompt().contains("Tolerance=Model  Author=  "));
        assert!(a.prompt().contains("MaxDegree=None"));
        typed(
            &mut a,
            "Tolerance=0.5\nMaxDegree=5\nTolerance=model\nMaxDegree=none\n",
        );
        assert_eq!(a.iges, hd::IgesOptions::default());
        let d = scratch("iges-refused");
        let out = d.join("part.txt");
        typed(&mut a, &format!("{}\n", out.display()));
        assert_eq!(
            last(&a),
            "IGESExport: the file name must end in .igs or .iges"
        );
        assert!(!out.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
