// SPDX-License-Identifier: GPL-3.0-or-later
//! `Purge <type>` (#67): deletes what nothing uses in one document table, as ONE Undo step,
//! and says how many entries went. `Purge` alone keeps purging block definitions, layers,
//! materials and linetypes together (`exchange`). What counts as unused is defined per
//! table in host_document (`PurgeTable`).
//!
//! OURS: the type is typed after the command, in any case, its words apart or together
//! (`Purge Block Definitions`, `Purge blockdefinitions`). A name that is no type is
//! refused and nothing is purged.
use super::App;
use narwhal_host_document::PurgeTable;

/// Every type: its name, its entries' name for one and for more, and its table. A type
/// without a table gives the reason.
type Row = (
    &'static str,
    [&'static str; 2],
    Result<PurgeTable, &'static str>,
);
const TYPES: [Row; 10] = [
    (
        "Annotation Styles",
        ["annotation style", "annotation styles"],
        Ok(PurgeTable::AnnotationStyles),
    ),
    ("Bitmaps", ["bitmap", "bitmaps"], Ok(PurgeTable::Bitmaps)),
    (
        "Block Definitions",
        ["block definition", "block definitions"],
        Ok(PurgeTable::BlockDefinitions),
    ),
    (
        "Environments",
        ["environment", "environments"],
        Err("the document has no environment table yet"),
    ),
    ("Groups", ["group", "groups"], Ok(PurgeTable::Groups)),
    (
        "Hatch Patterns",
        ["hatch pattern", "hatch patterns"],
        Ok(PurgeTable::HatchPatterns),
    ),
    ("Layers", ["layer", "layers"], Ok(PurgeTable::Layers)),
    (
        "Linetypes",
        ["linetype", "linetypes"],
        Ok(PurgeTable::Linetypes),
    ),
    (
        "Materials",
        ["material", "materials"],
        Ok(PurgeTable::Materials),
    ),
    (
        "Textures",
        ["texture", "textures"],
        Err("the document has no texture table yet; a texture is part of its material"),
    ),
];

/// A type's name as it is compared: letters only, in lower case.
fn key(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

impl App {
    pub(super) fn purge_type(&mut self, typed: &str) -> Result<String, String> {
        let wanted = key(typed);
        let Some((name, [one, more], table)) = TYPES.iter().find(|(n, ..)| key(n) == wanted) else {
            let names: Vec<&str> = TYPES.iter().map(|(n, ..)| *n).collect();
            return Err(format!(
                "Purge: there is no type \"{}\" (type one of {}, or Purge alone)",
                typed.trim(),
                names.join(", ")
            ));
        };
        let table = table.map_err(|why| format!("Purge: {name} cannot be purged: {why}"))?;
        self.ensure_authority().map_err(|e| format!("Purge: {e}"))?;
        let authority = self.history.authority.as_mut().expect("set above");
        let count = authority
            .step("Purge", |t| t.purge_table(table))
            .map_err(|e| format!("Purge {name}: {e}"))?;
        if count == 0 {
            return Ok(format!("Purge {name}: no unused {more}"));
        }
        self.history.refresh_all(&mut self.scene.doc)?;
        self.scene.selected.clear();
        self.scene.rebuild();
        Ok(format!(
            "Purged {count} unused {}",
            if count == 1 { one } else { more }
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::{app, typed};
    use crate::app::App;
    use narwhal_host_document::Document;

    fn doc(a: &App) -> &Document {
        &a.history.authority.as_ref().unwrap().doc
    }
    fn last(a: &App) -> String {
        a.hud.cmd.transcript().last().cloned().unwrap_or_default()
    }
    fn opened() -> App {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("nw-purge-{}-{n}.3dm", std::process::id()));
        narwhal_host_document::testing::write_purge_fixture(&path).unwrap();
        let mut a = app();
        typed(&mut a, &format!("Open {}\n", path.display()));
        assert_eq!(doc(&a).dim_styles().len(), 7, "{}", last(&a));
        std::fs::remove_file(&path).unwrap();
        a
    }

    /// Each type through the command line: what went, how many, and one Undo step.
    #[test]
    fn purge_by_type_reports_and_is_one_undo_step() {
        let mut a = opened();
        let sizes = |a: &App| {
            let d = doc(a);
            [
                d.dim_styles().len(),
                d.embedded_files().len(),
                d.hatch_patterns().len(),
                d.groups().len(),
            ]
        };
        let all = sizes(&a);
        for (line, said, at) in [
            (
                "Purge Annotation Styles",
                "Purged 2 unused annotation styles",
                0,
            ),
            ("purge bitmaps", "Purged 2 unused bitmaps", 1),
            ("-Purge HatchPatterns", "Purged 2 unused hatch patterns", 2),
            ("_Purge _Groups", "Purged 2 unused groups", 3),
        ] {
            let steps = doc(&a).undo_count();
            typed(&mut a, &format!("{line}\n"));
            assert_eq!(last(&a), said);
            let mut want = all;
            want[at] -= 2;
            assert_eq!(sizes(&a), want, "{line}");
            assert_eq!(doc(&a).undo_count(), steps + 1);
            typed(&mut a, "Undo\n");
            assert_eq!(sizes(&a), all, "{line}: Undo");
        }
    }

    /// A type purges only its own table, where main purged four whatever was typed.
    #[test]
    fn a_typed_type_leaves_the_other_tables_alone() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n4,0,0\n");
        let id = doc(&a).layers()[0].clone();
        a.history
            .authority
            .as_mut()
            .unwrap()
            .step("Layer", |t| {
                t.add_layer(narwhal_host_document::Layer {
                    id: narwhal_host_document::Id::new_random(),
                    name: "Spare".into(),
                    ..id
                })
            })
            .unwrap();
        typed(&mut a, "Purge Groups\n");
        assert_eq!(last(&a), "Purge Groups: no unused groups");
        assert_eq!(doc(&a).layers().len(), 2);
        let steps = doc(&a).undo_count();
        typed(&mut a, "Purge Layers\n");
        assert_eq!(last(&a), "Purged 1 unused layer");
        assert_eq!(
            (doc(&a).layers().len(), doc(&a).undo_count()),
            (1, steps + 1)
        );
        typed(&mut a, "Purge Layers\n");
        assert_eq!(last(&a), "Purge Layers: no unused layers");
        assert_eq!(doc(&a).undo_count(), steps + 1, "nothing to undo");
    }

    /// Types without a table, and names that are no type, purge nothing and say why.
    #[test]
    fn types_without_a_table_are_refused_by_name() {
        let mut a = opened();
        let before = a.history.authority.as_ref().unwrap().doc.undo_count();
        for (line, said) in [
            (
                "Purge Textures",
                "Textures cannot be purged: the document has no texture table yet",
            ),
            (
                "Purge Environments",
                "Environments cannot be purged: the document has no environment table yet",
            ),
            ("Purge Everything", "there is no type \"Everything\""),
            ("Purge Layers Groups", "there is no type \"Layers Groups\""),
        ] {
            typed(&mut a, &format!("{line}\n"));
            assert!(last(&a).contains(said), "{line}: {}", last(&a));
            assert_eq!(doc(&a).undo_count(), before, "{line}");
        }
        assert_eq!(doc(&a).groups().len(), 4);
    }

    /// `Purge` alone: the four tables and (the per-table options' default) empty groups,
    /// never styles or images.
    #[test]
    fn purge_alone_is_unchanged() {
        let mut a = opened();
        typed(&mut a, "Purge\n");
        assert_eq!(
            last(&a),
            "Purged 0 block definition(s), 0 layer(s), 0 material(s), 0 linetype(s), 2 group(s)"
        );
        let d = doc(&a);
        assert_eq!(
            (
                d.groups().len(),
                d.dim_styles().len(),
                d.hatch_patterns().len()
            ),
            (2, 7, 7)
        );
    }

    /// The menu row exists and is enabled (`file_menu_rows_are_enabled` holds it to the
    /// host's keys), and the help line names the types.
    #[test]
    fn the_help_line_names_the_types() {
        let help = crate::help_lines::HELP
            .iter()
            .find(|(n, _)| *n == "Purge")
            .unwrap()
            .1;
        for word in ["Groups", "Annotation Styles", "Bitmaps", "Hatch Patterns"] {
            assert!(help.contains(word), "{word}");
        }
    }
}
