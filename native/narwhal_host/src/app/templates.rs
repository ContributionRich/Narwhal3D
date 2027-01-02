// SPDX-License-Identifier: GPL-3.0-or-later
//! SaveAsTemplate and `New <template>` (#100).
//!
//! OURS, because the checklist has no description of them:
//! * A template is an ordinary `.narwhal` file: units, tolerances, layers, styles, named
//!   views, construction planes, layout pages, notes, panes and the objects. The templates folder is
//!   `templates` beside the user's preferences file.
//! * `SaveAsTemplate [Overwrite=Yes] <name or file>` writes one. Without a name the save
//!   dialog starts in the templates folder. The open document keeps its file, its Undo
//!   steps and its unsaved mark.
//! * `New <name or file>` starts an Untitled document from one, after New's question about
//!   unsaved changes. Plain `New` is unchanged.
//! * A word without a folder is a name in the templates folder; anything else is a file.
use super::file_dialogs::{start_dir, FileRequest, PROJECT_EXT};
use super::App;
use std::path::{Path, PathBuf};

pub(super) const NAME: &str = "SaveAsTemplate";

/// How many template names a refusal lists.
const LISTED: usize = 10;

/// The `.narwhal` file `text` names: a name in `folder`, or a file when it has a folder
/// of its own.
fn template_file(text: &str, folder: Option<&Path>) -> Result<PathBuf, String> {
    let text = text.trim().trim_matches('"').trim();
    if text.is_empty() {
        return Err("type a template name or a file".into());
    }
    let path = Path::new(text);
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    // A name may hold a dot ("Part 2.5"), so only the extension of another file format
    // is refused.
    if let Some(e) = ext
        .as_deref()
        .filter(|e| *e != PROJECT_EXT && super::file_dialogs::IMPORT_FORMATS.contains(e))
    {
        return Err(format!("a template is a .narwhal file, not .{e}"));
    }
    let mut file = path.as_os_str().to_os_string();
    if ext.as_deref() != Some(PROJECT_EXT) {
        file.push(".");
        file.push(PROJECT_EXT);
    }
    if text.contains(['/', '\\']) {
        if path.file_name().is_none() || text.ends_with(['/', '\\']) {
            return Err(format!("'{text}' is a folder, not a template"));
        }
        return Ok(PathBuf::from(file));
    }
    if text.starts_with('.') || text.contains([':', '*', '?', '"', '<', '>', '|']) {
        return Err(format!("'{text}' cannot be a template name"));
    }
    let folder = folder.ok_or("there is no templates folder here; type a file with its folder")?;
    Ok(folder.join(file))
}

/// `Overwrite=Yes|No` before the name, and the name.
fn overwrite_option(text: &str) -> Result<(bool, &str), String> {
    let text = text.trim();
    let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    match word.split_once('=') {
        Some((k, v)) if k.eq_ignore_ascii_case("Overwrite") => {
            match v.to_ascii_lowercase().as_str() {
                "yes" | "y" => Ok((true, rest)),
                "no" | "n" => Ok((false, rest)),
                _ => Err(format!("Overwrite must be Yes or No, not '{v}'")),
            }
        }
        _ => Ok((false, text)),
    }
}

/// The templates in `folder`, by name.
fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| crate::authority::is_narwhal(p) && p.is_file())
        .filter_map(|p| Some(p.file_stem()?.to_string_lossy().into_owned()))
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

impl App {
    /// `templates` beside the preferences file.
    fn templates_folder(&self) -> Option<PathBuf> {
        let prefs = self.prefs_path.clone().or_else(|| {
            // Tests never reach the user's own folder.
            (!cfg!(test)).then(crate::prefs::path)?.ok()
        })?;
        Some(prefs.parent()?.join("templates"))
    }

    /// SaveAsTemplate's chooser: the templates folder, made when it is not there yet.
    pub(super) fn template_request(&self) -> FileRequest {
        let folder = self
            .templates_folder()
            .filter(|d| std::fs::create_dir_all(d).is_ok())
            .unwrap_or_else(|| start_dir(None));
        let stem = self
            .doc_file()
            .and_then(|p| Some(p.file_stem()?.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "Untitled".into());
        FileRequest {
            title: "Save as Template".to_string(),
            open: false,
            filters: vec![(
                "Narwhal 3D Templates".to_string(),
                vec![PROJECT_EXT.to_string()],
            )],
            start_dir: folder,
            file_name: Some(format!("{stem}.{PROJECT_EXT}")),
        }
    }

    /// `typed`: the text after the command (empty when the dialog gave `chosen`).
    pub(super) fn save_as_template(
        &mut self,
        typed: &str,
        chosen: Option<PathBuf>,
    ) -> Result<String, String> {
        let says = |e: String| format!("{NAME}: {e}");
        let folder = self.templates_folder();
        let (file, overwrite) = if typed.trim().is_empty() {
            let Some(chosen) = chosen else {
                return Err(super::typed_hint(NAME).replace("<path>", "<name or file>"));
            };
            let file = template_file(&chosen.to_string_lossy(), None).map_err(says)?;
            // The dialog asked about the file it named, not about one with an extension
            // added here.
            let asked = file == chosen;
            (file, asked)
        } else {
            let (overwrite, name) = overwrite_option(typed).map_err(says)?;
            let file = template_file(name, folder.as_deref()).map_err(says)?;
            (file, overwrite)
        };
        // A Save still being written finishes first: the file may be this one.
        self.drain_save();
        if self.doc_file().is_some_and(|own| same_file(&own, &file)) {
            return Err(says(format!(
                "{} is the open document's own file; use Save, or another name",
                file.display()
            )));
        }
        if file.is_dir() {
            return Err(says(format!("{} is a folder", file.display())));
        }
        let replaces = file.exists();
        if replaces && !overwrite {
            return Err(says(format!(
                "{} is already there; type \"{NAME} Overwrite=Yes <name or file>\" to replace it",
                file.display()
            )));
        }
        let parent = file.parent().filter(|p| !p.as_os_str().is_empty());
        if parent.is_some() && parent == folder.as_deref() {
            std::fs::create_dir_all(folder.as_deref().expect("just compared"))
                .map_err(|e| says(format!("the templates folder cannot be made: {e}")))?;
        }
        if let Some(p) = parent.filter(|p| !p.is_dir()) {
            return Err(says(format!(
                "the folder '{}' does not exist -- nothing was saved",
                p.display()
            )));
        }
        self.ensure_authority().map_err(says)?;
        // Written beside its place and moved there: a failed save leaves an older template.
        let note = self
            .copy_snapshot(NAME)?
            .write(&file)
            .map_err(|e| says(crate::authority::save_hint(e.message(), &file)))?;
        let done = if replaces { "replaced" } else { "saved" };
        let note = note.map_or_else(String::new, |n| format!(" ({n})"));
        Ok(format!(
            "{NAME}: {done} {} -- the current model is unchanged{note}",
            file.display()
        ))
    }

    /// The template `New <text>` starts from; refused by name when it is not there.
    pub(super) fn template_to_open(&self, text: &str) -> Result<PathBuf, String> {
        let folder = self.templates_folder();
        let file = template_file(text, folder.as_deref()).map_err(|e| format!("New: {e}"))?;
        if file.is_file() {
            return Ok(file);
        }
        let mut e = format!("New: there is no template {}", file.display());
        if let Some(folder) = folder.filter(|f| file.parent() == Some(f.as_path())) {
            let names = names_in(&folder);
            if !names.is_empty() {
                let more = names.len().saturating_sub(LISTED);
                e += &format!(
                    "; the templates there: {}",
                    names[..names.len() - more].join(", ")
                );
                if more > 0 {
                    e += &format!(" and {more} more");
                }
            }
        }
        Err(e)
    }

    /// An Untitled, unmodified document with the template's content and nothing to Undo.
    /// Its first Save asks for a name, so the template is not written over. The document on
    /// show is replaced only once the template was read whole.
    pub(super) fn new_from_template(&mut self, path: PathBuf) -> Result<String, String> {
        let says = |e: String| {
            let e = e.strip_prefix("Open: ").unwrap_or(&e);
            format!("New: the template {} cannot be used: {e}", path.display())
        };
        self.cancel_load();
        let stage = crate::load_open::stage_dir().map_err(says)?;
        let now = self.load_revision();
        let pending = crate::load_open::submit(&path, &stage, now).map_err(|e| {
            let _ = std::fs::remove_dir(&stage);
            says(e)
        })?;
        let mut h = pending.finish(now).map_err(says)?;
        h.authority.doc.rehome_untitled();
        let n = h.shown.objects.len();
        self.commit_loaded(h).map_err(says)?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        Ok(format!(
            "New model (Untitled) from the template {name} ({n} objects)"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::file_dialogs::tests::{chooser_app, scratch};
    use crate::app::tests::{app, last, typed};

    /// Preferences in `d`, so the templates folder is `d/templates`.
    fn at(a: &mut App, d: &Path) -> PathBuf {
        a.prefs_path = Some(d.join("preferences.json"));
        d.join("templates")
    }

    fn doc(a: &App) -> &narwhal_host_document::Document {
        &a.history.authority.as_ref().unwrap().doc
    }

    /// Inches, a layer, a text, a line, a named plane and a layout page.
    fn filled(a: &mut App) {
        typed(
            a,
            "-Units Inches No\n-Layer\nWalls\nSetDocumentUserText\nclient\nAcme\n\
             Line\n0,0,0\n3,4,0\nNamedCPlane\nSaveAs\nBase\nLayout\nSheet\n",
        );
    }

    fn content(a: &App) -> String {
        let d = doc(a);
        let layers: Vec<_> = d
            .layers()
            .iter()
            .map(|l| (l.name.clone(), l.color))
            .collect();
        let objects: Vec<_> = (a.scene.doc.objects.iter())
            .map(|o| (o.id, format!("{:?}", o.geometry)))
            .collect();
        let sheets: Vec<_> = (d.layouts().iter())
            .map(|l| (l.id, l.name.clone(), l.size_mm))
            .collect();
        let planes: Vec<_> = d.named_cplanes().iter().map(|c| c.name.clone()).collect();
        format!(
            "{:?} {layers:?} {objects:?} {planes:?} {:?} {:?}",
            d.units(),
            sheets,
            d.document_user_text()
        )
    }

    /// Saved by name into the folder (made on the way), then used: everything is there,
    /// the new document is Untitled and clean, and its changes never reach the template.
    #[test]
    fn a_template_is_saved_and_starts_a_new_document() {
        let d = scratch("template");
        let mut a = app();
        let folder = at(&mut a, &d);
        filled(&mut a);
        typed(&mut a, "SplitViewportHorizontal\n");
        let panes = a.scene.views.len();
        let (want, state) = (content(&a), doc(&a).edit_state());
        assert!(
            ["Walls", "Base", "Acme", "Sheet"]
                .iter()
                .all(|w| want.contains(w)),
            "{want}"
        );
        a.scene.selected = vec![0];
        typed(&mut a, "SaveAsTemplate Shop plan 2.5\n");
        let file = folder.join("Shop plan 2.5.narwhal");
        assert!(
            last(&a).starts_with("SaveAsTemplate: saved ") && file.is_file(),
            "{}",
            last(&a)
        );
        assert_eq!(a.doc_file(), None, "the model keeps having no file");
        assert!(a.is_dirty(), "a template does not save the model");
        assert_eq!(doc(&a).edit_state(), state);
        assert_eq!(a.scene.selected, [0], "the selection stays");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        let bytes = std::fs::read(&file).unwrap();

        // Another program start: an empty model in millimetres.
        let mut b = app();
        at(&mut b, &d);
        b.ensure_authority().unwrap();
        assert_ne!(content(&b), want);
        assert_ne!(b.scene.views.len(), panes);
        typed(&mut b, "New shop plan 2.5\n");
        if !cfg!(any(windows, target_os = "macos")) {
            assert!(
                last(&b).contains("no template") && last(&b).ends_with("there: Shop plan 2.5"),
                "{}",
                last(&b)
            );
        }
        typed(&mut b, "New Shop plan 2.5\n");
        assert_eq!(
            last(&b),
            "New model (Untitled) from the template Shop plan 2.5 (1 objects)"
        );
        assert_eq!(content(&b), want);
        assert_eq!(b.scene.views.len(), panes, "the panes come along");
        assert!(!b.is_dirty() && b.doc_file().is_none());
        typed(&mut b, "Undo\n");
        assert_eq!(content(&b), want, "nothing to undo");
        typed(&mut b, "Point\n1,1,1\n");
        assert!(b.is_dirty());
        typed(&mut b, "Save\n");
        assert!(last(&b).contains("type \"Save <path>\""), "{}", last(&b));
        typed(
            &mut b,
            &format!("Save {}\n", d.join("job.narwhal").display()),
        );
        assert!(!b.is_dirty(), "{}", last(&b));
        assert_eq!(
            std::fs::read(&file).unwrap(),
            bytes,
            "the template is as it was"
        );
        let job = narwhal_host_document::Document::open_narwhal(&d.join("job.narwhal")).unwrap();
        assert_eq!(job.object_ids().len(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A taken name is refused unless `Overwrite=Yes`; the open document's own file always.
    #[test]
    fn a_taken_name_needs_overwrite() {
        let d = scratch("template-taken");
        let mut a = app();
        let folder = at(&mut a, &d);
        typed(&mut a, "Point\n1,2,3\nSaveAsTemplate T\n");
        let file = folder.join("T.narwhal");
        let first = std::fs::read(&file).unwrap();
        typed(&mut a, "Point\n4,5,6\n");
        for cmd in ["SaveAsTemplate T", "SaveAsTemplate Overwrite=No T.narwhal"] {
            typed(&mut a, &format!("{cmd}\n"));
            assert!(
                last(&a).contains("is already there") && last(&a).contains("Overwrite=Yes"),
                "{}",
                last(&a)
            );
            assert_eq!(std::fs::read(&file).unwrap(), first);
        }
        typed(&mut a, "SaveAsTemplate Overwrite=Maybe T\n");
        assert!(last(&a).contains("must be Yes or No"), "{}", last(&a));
        typed(&mut a, "SaveAsTemplate overwrite=yes T\n");
        assert!(last(&a).contains(": replaced "), "{}", last(&a));
        let n = |p: &Path| {
            let d = narwhal_host_document::Document::open_narwhal(p).unwrap();
            d.object_ids().len()
        };
        assert_eq!(n(&file), 2);

        let own = d.join("own.narwhal");
        typed(&mut a, &format!("Save {}\nPoint\n7,8,9\n", own.display()));
        typed(
            &mut a,
            &format!("SaveAsTemplate Overwrite=Yes {}\n", own.display()),
        );
        assert!(last(&a).contains("own file"), "{}", last(&a));
        assert_eq!(n(&own), 2);
        assert!(a.is_dirty());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The dialog starts in the templates folder and its answer is a file; Cancel writes
    /// nothing. A name it completed to one that exists was not asked about: refused.
    #[test]
    fn the_dialog_starts_in_the_templates_folder() {
        let d = scratch("template-dialog");
        let folder = d.join("templates");
        let file = folder.join("Part.narwhal");
        let (mut a, asked) = chooser_app(vec![
            None,
            Some(folder.join("Part")),
            Some(folder.join("Part")),
            Some(file.clone()),
            Some(folder.join("Part.3dm")),
        ]);
        at(&mut a, &d);
        typed(&mut a, "Point\n1,2,3\nSaveAsTemplate\n");
        assert_eq!(last(&a), "SaveAsTemplate cancelled");
        assert!(!file.exists());
        {
            let r = &asked.borrow()[0];
            assert_eq!(r.title, "Save as Template");
            assert_eq!(r.start_dir, folder);
            assert!(!r.open && folder.is_dir());
            assert_eq!(r.file_name.as_deref(), Some("Untitled.narwhal"));
            assert_eq!(r.filters[0].1, ["narwhal"]);
        }
        typed(&mut a, "SaveAsTemplate\n");
        assert!(
            last(&a).contains(": saved ") && file.is_file(),
            "{}",
            last(&a)
        );
        typed(&mut a, "SaveAsTemplate\n");
        assert!(last(&a).contains("is already there"), "{}", last(&a));
        typed(&mut a, "SaveAsTemplate\n");
        assert!(last(&a).contains(": replaced "), "{}", last(&a));
        typed(&mut a, "SaveAsTemplate\n");
        assert!(last(&a).contains("not .3dm"), "{}", last(&a));
        // No dialog at all: how to type it.
        a.chooser = None;
        a.dialogs = false;
        typed(&mut a, "SaveAsTemplate\n");
        assert!(
            last(&a).contains("SaveAsTemplate <name or file>"),
            "{}",
            last(&a)
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Names that are no names, folders, and a folder that cannot be written: refused by
    /// name, nothing written and an older template kept.
    #[test]
    fn what_cannot_be_written_is_refused() {
        let d = scratch("template-refused");
        let mut a = app();
        let folder = at(&mut a, &d);
        typed(&mut a, "Point\n1,2,3\n");
        let gone = d.join("gone").join("t");
        for (name, want) in [
            ("part.step".to_string(), "not .step"),
            ("a:b".into(), "cannot be a template name"),
            ("..".into(), "cannot be a template name"),
            (format!("{}/", d.display()), "is a folder"),
            (gone.display().to_string(), "does not exist"),
        ] {
            typed(&mut a, &format!("SaveAsTemplate {name}\n"));
            assert!(last(&a).contains(want), "{name}: {}", last(&a));
        }
        typed(&mut a, "SaveAsTemplate Overwrite=Yes\n");
        assert!(last(&a).contains("type a template name"), "{}", last(&a));
        assert!(!folder.exists(), "nothing was written");
        // A file where the templates folder should be.
        std::fs::write(&folder, b"x").unwrap();
        typed(&mut a, "SaveAsTemplate T\n");
        assert!(last(&a).contains("folder cannot be made"), "{}", last(&a));
        std::fs::remove_file(&folder).unwrap();
        std::fs::create_dir_all(folder.join("T.narwhal")).unwrap();
        typed(&mut a, "SaveAsTemplate Overwrite=Yes T\n");
        assert!(last(&a).contains("T.narwhal is a folder"), "{}", last(&a));
        assert_eq!(doc(&a).object_ids().len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A missing template is refused before the question about unsaved changes; a damaged
    /// one after it. Both leave the open document, its file and its unsaved mark.
    #[test]
    fn a_missing_or_damaged_template_changes_nothing() {
        let d = scratch("template-damaged");
        let mut a = app();
        let folder = at(&mut a, &d);
        filled(&mut a);
        typed(&mut a, "SaveAsTemplate Good\n");
        let good = std::fs::read(folder.join("Good.narwhal")).unwrap();
        std::fs::write(folder.join("Cut.narwhal"), &good[..good.len() / 2]).unwrap();
        std::fs::write(folder.join("Text.narwhal"), b"no template").unwrap();
        let own = d.join("own.narwhal");
        typed(&mut a, &format!("Save {}\nPoint\n1,2,3\n", own.display()));
        let (before, generation) = (content(&a), a.generation);
        let same = |a: &App| {
            assert_eq!(content(a), before);
            assert_eq!(a.generation, generation);
            assert_eq!(a.doc_file().as_deref(), Some(own.as_path()));
            assert!(a.is_dirty());
        };
        typed(&mut a, "New Missing\n");
        assert!(
            last(&a).starts_with("New: there is no template")
                && last(&a).ends_with("there: Cut, Good, Text"),
            "{}",
            last(&a)
        );
        assert!(a.doc_prompt.is_none());
        same(&a);
        typed(&mut a, "New Good.3dm\n");
        assert!(last(&a).contains("not .3dm"), "{}", last(&a));
        for name in ["Cut", "Text"] {
            typed(&mut a, &format!("New {name}\n"));
            assert!(last(&a).contains("(Yes/No/Cancel)"), "{}", last(&a));
            typed(&mut a, "No\n");
            assert!(
                last(&a).starts_with("New: the template ") && last(&a).contains("cannot be used"),
                "{}",
                last(&a)
            );
            same(&a);
        }
        // Cancel keeps the document; No goes on with a sound template.
        typed(&mut a, "New Good\nCancel\n");
        assert_eq!(last(&a), "New cancelled");
        same(&a);
        typed(&mut a, "New Good\nNo\n");
        assert!(last(&a).contains("from the template Good"), "{}", last(&a));
        assert!(a.doc_file().is_none() && !a.is_dirty());
        assert_eq!(a.scene.doc.objects.len(), 1);
        // Plain New still starts empty.
        typed(&mut a, "New\n");
        assert_eq!(last(&a), crate::app::unsaved::NEW_DONE);
        assert!(a.scene.doc.objects.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_long_list_of_templates_is_cut() {
        let d = scratch("template-list");
        let mut a = app();
        let folder = at(&mut a, &d);
        std::fs::create_dir_all(&folder).unwrap();
        for k in 10..22 {
            std::fs::write(folder.join(format!("T{k}.narwhal")), b"").unwrap();
        }
        std::fs::write(folder.join("notes.txt"), b"").unwrap();
        typed(&mut a, "New X\n");
        assert!(
            last(&a)
                .ends_with("there: T10, T11, T12, T13, T14, T15, T16, T17, T18, T19 and 2 more"),
            "{}",
            last(&a)
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn it_is_in_the_tables_and_enabled_on_the_file_menu() {
        use narwhal_host_chrome::content::MenuRow;
        fn find(rows: &[MenuRow], out: &mut Vec<(bool, String)>) {
            for r in rows {
                match r {
                    MenuRow::Item {
                        command: Some(c),
                        enabled,
                        label,
                        ..
                    } if c == "saveastemplate" => out.push((*enabled, label.clone())),
                    MenuRow::Submenu { rows, .. } => find(rows, out),
                    _ => {}
                }
            }
        }
        assert!(crate::app::HOST_RUN_COMMANDS.contains(&NAME));
        assert!(crate::app::HOST_CHROME_KEYS.contains(&"saveastemplate"));
        assert!(crate::help_lines::help_line(NAME).is_some());
        let mut a = app();
        a.enable_chrome().unwrap();
        let menus = a.hud.chrome.as_ref().unwrap().menus();
        let (_, rows) = menus
            .iter()
            .find(|(n, _)| n.trim_start_matches('&') == "File")
            .unwrap();
        let mut found = Vec::new();
        find(rows, &mut found);
        assert_eq!(found, [(true, "Save as Template...".to_string())]);
    }
}
