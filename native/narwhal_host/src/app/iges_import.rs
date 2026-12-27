// SPDX-License-Identifier: GPL-3.0-or-later
//! IGESImport (#970): an IGES file as exact geometry in the units of the document
//! (`Transaction::import_iges`), as Import does it. One prompt takes the option and the file;
//! the option lasts for the session and also applies to Import and Open of an IGES file.
//! OURS: the prompt text (IGESExport's).
use super::file_dialogs::FileRequest;
use super::iges_export::is_iges;
use super::nzcmds::user_path;
use super::{App, Chosen};
use narwhal_command_core::protocol::{OptionKind, OptionSpec, Value};
use narwhal_host_document as hd;
use std::path::PathBuf;

pub(super) const NAME: &str = "IGESImport";
pub(super) const YES: &str = "Yes";

pub(super) fn option_specs(o: &hd::IgesImportOptions) -> Vec<OptionSpec> {
    vec![OptionSpec {
        name: "AppendLayerLevelToName".into(),
        kind: OptionKind::Enum(vec!["No".into(), YES.into()]),
        default: Some(Value::Text(if o.append_level { YES } else { "No" }.into())),
    }]
}

impl App {
    /// Enter at the prompt: the chooser's file (`None`: cancelled).
    pub(super) fn iges_import_choose(&mut self) -> Result<Option<PathBuf>, String> {
        let request = FileRequest {
            title: NAME.into(),
            filters: vec![("IGES".into(), vec!["igs".into(), "iges".into()])],
            ..self
                .command_request("import")
                .expect("Import has a chooser")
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

    pub(super) fn iges_read_typed(&mut self, text: &str) -> Result<String, String> {
        let mut path = user_path(text);
        if path.extension().is_none() {
            path.set_extension("igs");
        }
        self.iges_read(path)
    }

    pub(super) fn iges_read(&mut self, path: PathBuf) -> Result<String, String> {
        if !is_iges(&path) {
            return Err(format!("{NAME}: the file name must end in .igs or .iges"));
        }
        self.exchange("import", Some(path))
            .map_err(|e| e.replacen("Import", NAME, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::super::file_dialogs::tests::{chooser_app, scratch};
    use super::super::tests::{app, last, typed};
    use super::*;
    use crate::app::Key;
    use std::path::Path;

    fn doc(a: &App) -> &hd::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    /// The geometry kernel is not linked in every build: a kernel test skips without it.
    fn linked() -> bool {
        let required = std::env::var_os("NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE").is_some();
        assert!(hd::geometry_core_available() || !required);
        hd::geometry_core_available()
    }

    /// A cylinder of radius 2 and height 5, as IGESExport writes it in `unit`: with "Inches"
    /// the file holds the numbers 2 and 5 in inches, all of it on level 15 when asked.
    fn cylinder(d: &Path, unit: &str, leveled: bool) -> PathBuf {
        let mut a = app();
        let mm = if unit == "Inches" { 25.4 } else { 1.0 };
        typed(
            &mut a,
            &format!("Cylinder\n0,0,0\n{}\n{}\nSelAll\n", 2.0 * mm, 5.0 * mm),
        );
        let file = d.join(format!("{unit}.igs"));
        typed(
            &mut a,
            &format!("IGESExport\nUnits={unit}\n{}\n", file.display()),
        );
        assert!(last(&a).starts_with("Exported 1 object(s)"), "{}", last(&a));
        if leveled {
            let text = std::fs::read_to_string(&file).unwrap();
            // The first of the two directory lines of the solid (186); field 5 is the level.
            let at = text
                .split_inclusive('\n')
                .scan(0, |at, l| {
                    *at += l.len();
                    Some((*at - l.len(), l))
                })
                .find(|(_, l)| l.starts_with("     186") && l.as_bytes()[72] == b'D')
                .unwrap()
                .0;
            let text = format!("{}{:>8}{}", &text[..at + 32], 15, &text[at + 40..]);
            std::fs::write(&file, text).unwrap();
        }
        file
    }

    fn master(a: &App) -> &hd::Master {
        let o = doc(a).objects().last().unwrap();
        assert_eq!(o.geometry.recipe(), None);
        o.master.as_ref().expect("an exact master")
    }

    fn volume(a: &App) -> f64 {
        master(a).summary["volume"].as_f64().unwrap()
    }

    fn layer_names(a: &App) -> Vec<String> {
        doc(a).layers().iter().map(|l| l.name.clone()).collect()
    }

    #[test]
    fn iges_import_is_in_the_command_tables() {
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
        assert!(crate::app::HOST_DISPATCH_KEYS.contains(&NAME.to_lowercase().as_str()));
    }

    #[test]
    fn a_cylinder_arrives_exact_selected_and_as_one_undo_step() {
        if !linked() {
            return;
        }
        let d = scratch("iges-in");
        let file = cylinder(&d, "Millimeters", false);
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        let (steps, units) = (doc(&a).undo_count(), doc(&a).units());
        typed(&mut a, "IGESImport\n");
        assert_eq!(
            a.prompt(),
            "IGES file name, or Enter to choose ( AppendLayerLevelToName=No ):"
        );
        typed(&mut a, &format!("{}\n", file.with_extension("").display()));
        assert_eq!(
            last(&a),
            "Imported 1 object(s) from Millimeters.igs (IGES, Millimeters)"
        );
        let summary = &master(&a).summary;
        assert_eq!(
            summary["face_types"],
            serde_json::json!({"PLANE": 2, "CYLINDER": 1})
        );
        assert_eq!(summary["airtight"], serde_json::json!(true));
        let wanted = std::f64::consts::PI * 20.0;
        assert!((volume(&a) / wanted - 1.0).abs() < 1e-9, "{}", volume(&a));
        assert_eq!(a.scene.selected, vec![1]);
        assert_eq!(doc(&a).undo_count(), steps + 1);
        assert_eq!(doc(&a).units(), units);
        typed(&mut a, "Undo\n");
        assert_eq!(doc(&a).objects().count(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_inch_file_is_scaled_on_import_and_insert_and_open_takes_its_units() {
        if !linked() {
            return;
        }
        let d = scratch("iges-inch");
        let file = cylinder(&d, "Inches", false);
        let inches = std::f64::consts::PI * 20.0;
        let wanted = inches * 25.4f64.powi(3);
        for command in ["IGESImport\n", "Import "] {
            let mut a = app();
            let units = doc(&a).units();
            typed(&mut a, &format!("{command}{}\n", file.display()));
            assert!((volume(&a) / wanted - 1.0).abs() < 1e-9, "{}", volume(&a));
            assert_eq!(doc(&a).units(), units);
        }

        let mut a = app();
        let units = doc(&a).units();
        typed(&mut a, &format!("Insert {}\n", file.display()));
        assert_eq!(last(&a), "Insertion point:");
        let reach = a.insert_preview([0.0; 3]);
        let reach = reach.iter().flatten().fold(0.0f64, |m, p| m.max(p[2]));
        assert!((reach - 127.0).abs() < 1e-3, "{reach}");
        typed(&mut a, "0,0,0\n1\n0\n");
        assert_eq!(doc(&a).units(), units);
        let member = doc(&a).blocks()[0].members[0];
        let top = doc(&a).placement_bounds(member).unwrap()[5];
        assert!((top - 127.0).abs() < 1e-3, "{top}");

        let mut a = app();
        typed(&mut a, &format!("Open {}\n", file.display()));
        assert!((volume(&a) / inches - 1.0).abs() < 1e-9, "{}", volume(&a));
        assert_eq!(doc(&a).units().0, 8);
        let tolerance = doc(&a).units().1;
        assert!((tolerance - 0.01 / 25.4).abs() < 1e-9, "{tolerance}");
        assert_eq!(doc(&a).undo_count(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// SplitMix64: the same damage on every run.
    struct Seeded(u64);
    impl Seeded {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            ((z ^ (z >> 31)) % n as u64) as usize
        }
    }

    /// `whole` cut short, or with one to eight bytes overwritten.
    fn damaged(whole: &[u8], seed: u64) -> Vec<u8> {
        let mut r = Seeded(seed);
        let mut out = whole.to_vec();
        if seed.is_multiple_of(4) {
            out.truncate(r.below(whole.len()));
        } else {
            for _ in 0..=r.below(8) {
                let at = r.below(out.len());
                out[at] = if r.below(4) > 0 {
                    b"0123456789 ,;.-DPGST"[r.below(20)]
                } else {
                    r.below(256) as u8
                };
            }
        }
        out
    }

    /// A fault of the IGES reader would end this test's process. NARWHAL_IGES_DAMAGED: how
    /// many copies of each file to try.
    #[test]
    fn a_damaged_file_is_refused_or_partly_imported() {
        if !linked() {
            return;
        }
        let copies = std::env::var("NARWHAL_IGES_DAMAGED")
            .map_or(150, |n| n.parse::<u64>().expect("a number"));
        let d = scratch("iges-damaged");
        let mut a = app();
        typed(&mut a, "Box\n0,0,0\n4,5,0\n6\nSelAll\n");
        let block = d.join("box.igs");
        typed(&mut a, &format!("IGESExport\n{}\n", block.display()));
        assert!(last(&a).starts_with("Exported 1 object(s)"), "{}", last(&a));
        let file = d.join("damaged.igs");
        let (mut read, mut refused, mut stopped) = (0, 0, 0);
        for whole in [block, cylinder(&d, "Millimeters", false)] {
            let whole = std::fs::read(whole).unwrap();
            for seed in 0..copies {
                std::fs::write(&file, damaged(&whole, seed)).unwrap();
                let mut a = app();
                typed(&mut a, &format!("IGESImport\n{}\n", file.display()));
                let said = last(&a);
                if said.starts_with("Imported ") {
                    read += 1;
                    assert!(doc(&a).objects().count() > 0, "{seed}: {said}");
                } else {
                    refused += 1;
                    stopped += u32::from(said.contains("the IGES reader stopped on it"));
                    assert!(
                        said.starts_with("IGESImport: ")
                            && said.contains("damaged.igs")
                            && !said.contains("cap_"),
                        "{seed}: {said}"
                    );
                    assert_eq!(doc(&a).objects().count(), 0, "{seed}: {said}");
                }
            }
        }
        println!("{read} read, {refused} refused, {stopped} of them by a fault in the worker");
        assert!(read > 0 && refused > 0);
        // The next file is read as if nothing had happened.
        let mut a = app();
        typed(
            &mut a,
            &format!("IGESImport\n{}\n", d.join("box.igs").display()),
        );
        assert!((volume(&a) / 120.0 - 1.0).abs() < 1e-9, "{}", last(&a));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cancel_at_any_prompt_changes_nothing() {
        let (mut a, asked) = chooser_app(vec![None]);
        typed(&mut a, "Line\n0,0,0\n5,0,0\nSelAll\n");
        let revision = doc(&a).revision();
        typed(&mut a, "IGESImport\n");
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "IGESImport cancelled");
        typed(&mut a, "IGESImport\nAppendLayerLevelToName\n");
        a.key(Key::Esc, 0, "");
        assert_eq!(a.prompt(), "Command:");
        assert_eq!(last(&a), "IGESImport cancelled");
        typed(&mut a, "IGESImport\n\n");
        assert_eq!(last(&a), "IGESImport cancelled", "the chooser's Cancel");
        let r = asked.borrow();
        assert_eq!(r.len(), 1);
        assert!(r[0].open);
        assert_eq!(r[0].filters.len(), 1);
        assert_eq!(r[0].filters[0].1, ["igs", "iges"]);
        drop(r);
        assert_eq!(doc(&a).revision(), revision);
        assert_eq!(a.scene.selected, vec![0]);
        typed(&mut a, "IGESImport\nnone.step\n");
        assert_eq!(
            last(&a),
            "IGESImport: the file name must end in .igs or .iges"
        );
        typed(&mut a, "IGESImport\n/nonexistent/none.igs\n");
        assert!(last(&a).starts_with("IGESImport: "), "{}", last(&a));
        assert_eq!(doc(&a).revision(), revision);
    }

    #[test]
    fn the_layer_option_lasts_for_the_session() {
        if !linked() {
            return;
        }
        let d = scratch("iges-level");
        let file = cylinder(&d, "Millimeters", true);
        let (mut a, _) = chooser_app(vec![Some(file.clone()); 2]);
        typed(&mut a, "IGESImport\n\n");
        assert_eq!(layer_names(&a).last().unwrap(), "Level 15");
        assert_eq!(a.scene.selected, vec![0]);
        typed(&mut a, "IGESImport\nAppendLayerLevelToName=Yes\n");
        a.key(Key::Esc, 0, "");
        typed(&mut a, "IGESImport\n");
        assert!(a.prompt().contains("AppendLayerLevelToName=Yes"));
        typed(&mut a, "\n");
        assert_eq!(layer_names(&a).last().unwrap(), "Level 15 [15]");
        // Import and Open take it too.
        let layers = layer_names(&a).len();
        typed(&mut a, &format!("Import {}\n", file.display()));
        assert_eq!(layer_names(&a).len(), layers);
        let mut b = app();
        typed(&mut b, "IGESImport\nAppendLayerLevelToName=Yes\n");
        b.key(Key::Esc, 0, "");
        typed(&mut b, &format!("Open {}\n", file.display()));
        assert_eq!(layer_names(&b).last().unwrap(), "Level 15 [15]");
        typed(&mut b, "IGESImport\nAppendLayerLevelToName=No\n");
        assert!(b.prompt().contains("AppendLayerLevelToName=No"));
        b.key(Key::Esc, 0, "");
        let _ = std::fs::remove_dir_all(&d);
    }
}
