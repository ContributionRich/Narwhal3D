// SPDX-License-Identifier: GPL-3.0-or-later
use super::{App, Changed};
use crate::file_entry::{classify, Kind};
use std::path::PathBuf;
impl App {
    /// The actual winit drop event goes through precisely the same typed entry API.
    pub fn file_event(&mut self, event: &winit::event::WindowEvent) -> Option<Changed> {
        match event {
            winit::event::WindowEvent::DroppedFile(path) => Some(self.request_file(path.clone())),
            _ => None,
        }
    }

    /// An external path is data, never command text. A pending save question must
    /// retain its original action/path when another drop or instance arrives.
    pub fn file_entry_busy(&self) -> bool {
        self.doc_prompt.is_some()
            || self.loading()
            || self.dialog_purpose.is_some()
            || self.runner.active_name().is_some()
    }
    pub fn request_file(&mut self, path: PathBuf) -> Changed {
        let result = if self.file_entry_busy() {
            Err("Open: finish or cancel the current command or save question first".into())
        } else {
            // Today's app delivers an external file as `Open "<path>"` (launch/bootstrap
            // _open_launch_file): it REPLACES the document after the unsaved-changes
            // question; a foreign file opens as a new Untitled model.
            classify(&path).and_then(|_| self.guard(super::unsaved::Replace::Open(Some(path))))
        };
        match result {
            Ok(s) | Err(s) if !s.is_empty() => self.hud.cmd.message(s),
            _ => {}
        }
        self.sync();
        Changed {
            redraw: true,
            upload: true,
            geometry: true,
        }
    }
}
impl App {
    /// RT-06: a file named on the command line, after the window's document exists.
    /// A foreign file imports into the new document (one Undo step, not dirty-guarded:
    /// nothing is unsaved yet); a document was already opened by the loader. Returns
    /// the failure, also shown on the command line, so the process can report it.
    pub fn startup_import(&mut self, path: PathBuf) -> Result<(), String> {
        let r = match classify(&path) {
            Ok(Kind::Import) => self.open_foreign(&path).map(|m| self.hud.cmd.message(m)),
            Ok(Kind::Open) => Ok(()),
            Err(e) => Err(e),
        };
        if let Err(e) = &r {
            self.hud.cmd.message(e.clone());
        }
        self.sync();
        r
    }
}
impl App {
    /// Open of any supported file: a `.narwhal` project or `.3dm` through the staged
    /// loader, any other import format as a new model.
    pub(super) fn open_any(&mut self, path: Option<PathBuf>) -> Result<String, String> {
        match path {
            Some(p) if classify(&p) == Ok(Kind::Import) => self.open_foreign(&p),
            p => {
                let opened = self.open_file(p.clone());
                if let (Ok(_), Some(p)) = (&opened, &p) {
                    self.recent_add(p);
                }
                opened
            }
        }
    }

    /// MEASURED file_commands.OpenCmd._open: an interchange file opens as a NEW Untitled
    /// model (no Undo back to the previous one, unmodified) whose first Save proposes
    /// `<stem>.narwhal`; the file joins the recent files.
    pub(crate) fn open_foreign(&mut self, path: &std::path::Path) -> Result<String, String> {
        if !path.exists() {
            return Err(format!("Could not open {}: no such file", path.display()));
        }
        let fresh = crate::authority::Authority::new().map_err(|e| format!("Open: {e}"))?;
        let previous = std::mem::replace(
            &mut self.history,
            crate::edit::History::with_authority(fresh),
        );
        let msg = match self.history.import_message(path) {
            Ok(m) => m,
            Err(e) => {
                self.history = previous;
                return Err(format!("Open: {e}"));
            }
        };
        let a = self.history.authority.as_mut().expect("set above");
        a.doc.clear_history();
        let state = a.doc.edit_state();
        a.doc.mark_saved(state);
        a.suggested = Some(path.with_extension("narwhal"));
        let shown = crate::authority::display_cache(&a.doc)?;
        self.scene.replace_document(shown);
        self.generation += 1;
        self.recent_add(path);
        Ok(msg)
    }

    /// MEASURED file_commands.IncrementalSaveCmd: a sequentially-numbered `.narwhal` copy
    /// beside the document's file, never overwriting one (published by a hard link, or an
    /// exclusive create); the document keeps its own file and its unsaved state.
    pub(super) fn incremental_save(&mut self) -> Result<String, String> {
        self.save_copy("IncrementalSave", None)
    }

    /// DERIVED (help command list: "saves the current model, including unsaved data, to a
    /// new file; the current date and time will be added to the file name"): a copy beside
    /// the document's file named `<stem> <YYYY-MM-DD HH-MM-SS>` (OURS: the stamp format,
    /// UTC, and the " 2", " 3"... suffix on a same-second collision); the document keeps
    /// its own file and its unsaved state, like IncrementalSave.
    pub(super) fn save_a_copy(&mut self) -> Result<String, String> {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.save_copy("SaveACopy", Some(secs))
    }

    /// The whole document with its panes, taken for a copy: the document keeps its own
    /// file, its Undo steps and its unsaved state.
    pub(super) fn copy_snapshot(
        &mut self,
        label: &str,
    ) -> Result<narwhal_host_document::NarwhalSnapshot, String> {
        self.auto_cplane_lift();
        let (layout, views) = (self.scene.layout_json(), self.scene.document_views());
        self.sync_history_cplanes();
        let a = self.history.authority.as_mut().expect("has a document");
        a.doc.set_viewport_layout(&layout);
        a.doc.set_viewport_views(views);
        let (snapshot, _) = a
            .doc
            .narwhal_snapshot()
            .map_err(|e| format!("{label}: {}", e.message()))?;
        Ok(snapshot)
    }

    fn save_copy(&mut self, label: &str, stamp: Option<u64>) -> Result<String, String> {
        let current = self.doc_file().ok_or(format!(
            "{label}: the model has no file yet -- save the model first"
        ))?;
        let folder = current
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        let mut filename = current
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if current.extension().is_none() {
            filename.push_str(".narwhal");
        }
        if !folder.is_dir() {
            return Err(format!(
                "{label}: the folder '{}' does not exist -- nothing was saved",
                folder.display()
            ));
        }
        let next_name = |folder: &std::path::Path| -> Result<String, String> {
            let names: Vec<String> = std::fs::read_dir(folder)
                .map_err(|e| format!("{label}: {e}"))?
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            if let Some(secs) = stamp {
                return Ok(stamped_name(&filename, secs, &names));
            }
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            narwhal_pure_core::incremental_save::next_incremental_name(
                &filename,
                &names,
                cfg!(windows),
            )
            .map_err(|e| format!("{label}: {e:?}"))
        };
        let first = next_name(&folder)?;
        let snapshot = self.copy_snapshot(label)?;
        let temporary = folder.join(format!(
            ".narwhal-incremental-{}-{}.narwhal",
            std::process::id(),
            self.generation
        ));
        let written = snapshot
            .write(&temporary)
            .map_err(|e| e.message().to_string())
            .and_then(|_| {
                let mut name = first.clone();
                for attempt in 0..16 {
                    if attempt > 0 {
                        name = next_name(&folder)?;
                    }
                    let target = folder.join(&name);
                    match std::fs::hard_link(&temporary, &target) {
                        Ok(()) => return Ok(target),
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                        Err(_) => {
                            let file = std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(&target);
                            match file {
                                Ok(mut f) => {
                                    let mut src = std::fs::File::open(&temporary)
                                        .map_err(|e| e.to_string())?;
                                    if let Err(e) = std::io::copy(&mut src, &mut f) {
                                        let _ = std::fs::remove_file(&target);
                                        return Err(e.to_string());
                                    }
                                    return Ok(target);
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                                Err(e) => return Err(e.to_string()),
                            }
                        }
                    }
                }
                Err(
                    "too many concurrent filename collisions while publishing incremental copy"
                        .into(),
                )
            });
        let _ = std::fs::remove_file(&temporary);
        let published = written.map_err(|e| {
            format!(
                "{label}: could not save {}: {e}",
                folder.join(&first).display()
            )
        })?;
        Ok(format!(
            "{label}: saved copy {} -- the current model is unchanged",
            published.display()
        ))
    }

    /// recent_add: the file joins the shared recent list (never breaks the command).
    pub fn recent_add(&mut self, path: &std::path::Path) {
        if let Some(store) = &self.recent_store {
            let mut r = narwhal_startup::recent_files::RecentFiles::with_default_limit(store);
            r.load();
            let _ = r.add(path).and_then(|_| r.save());
        }
        self.refresh_recent_menu();
    }

    /// The recent files, newest first, that still exist.
    pub fn recent_files(&self) -> Vec<PathBuf> {
        self.recent_store.as_ref().map_or_else(Vec::new, |store| {
            let mut r = narwhal_startup::recent_files::RecentFiles::with_default_limit(store);
            r.load();
            r.existing_items().into_iter().map(PathBuf::from).collect()
        })
    }

    /// File > Recent File lists [`App::recent_files`]; a row runs `Open "<path>"`.
    pub fn refresh_recent_menu(&mut self) {
        let rows: Vec<(String, String)> = self
            .recent_files()
            .into_iter()
            .map(|p| {
                let label = p
                    .file_name()
                    .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into());
                (label, format!("Open \"{}\"", p.display()))
            })
            .collect();
        if let Some(c) = self.hud.chrome.as_mut() {
            c.set_recent_files(&rows);
        }
    }
}

/// `<stem> <YYYY-MM-DD HH-MM-SS>.<ext>` for `secs` (UTC), with " 2", " 3"... appended
/// when that name is already taken in `taken` (OURS; see `save_a_copy`).
pub(super) fn stamped_name(filename: &str, secs: u64, taken: &[String]) -> String {
    let (stem, ext) = match filename.rfind('.') {
        Some(i) if i > 0 => (&filename[..i], &filename[i..]),
        _ => (filename, ""),
    };
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    // Civil-from-days (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let base = format!(
        "{stem} {y:04}-{m:02}-{d:02} {:02}-{:02}-{:02}",
        tod / 3600,
        tod % 3600 / 60,
        tod % 60
    );
    let free = |n: &str| !taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    let mut name = format!("{base}{ext}");
    let mut k = 2;
    while !free(&name) {
        name = format!("{base} {k}{ext}");
        k += 1;
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, last, typed};
    use crate::document::Geometry;
    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nw-entry-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    #[test]
    fn b6_open_spaces_unicode_missing_and_unsupported() {
        let d = scratch("paths");
        let file = d.join("曲面 space é.3dm");
        let mut source = app();
        typed(&mut source, "Point\n1,2,3\n");
        source.save_file(Some(file.clone()), false).unwrap();
        let mut a = app();
        a.file_event(&winit::event::WindowEvent::DroppedFile(file))
            .expect("drop dispatched");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Point([1.0, 2.0, 3.0])
        ));
        assert!(!a.is_dirty());
        let mut empty = app();
        empty.request_file(d.join("missing file.3dm"));
        assert!(empty.scene.doc.objects.is_empty());
        assert!(!last(&empty).is_empty());
        a.file_event(&winit::event::WindowEvent::DroppedFile(d.join("bad.exe")))
            .expect("drop dispatched");
        assert!(last(&a).contains("unsupported file type"));
        assert_eq!(a.scene.doc.objects.len(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn b6_drop_cancel_preserves_dirty_document_and_original_target() {
        let d = scratch("cancel");
        let file = d.join("target.3dm");
        let mut source = app();
        typed(&mut source, "Point\n9,8,7\n");
        source.save_file(Some(file.clone()), false).unwrap();
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n3,4,0\n");
        let before = a.scene.doc.objects.clone();
        let generation = a.generation;
        a.file_event(&winit::event::WindowEvent::DroppedFile(file.clone()))
            .expect("drop dispatched");
        assert!(a.file_entry_busy());
        assert!(last(&a).starts_with("Save changes"));
        a.request_file(d.join("different.3dm"));
        typed(&mut a, "Cancel\n");
        assert_eq!(a.scene.doc.objects, before);
        assert_eq!(a.generation, generation);
        assert!(a.is_dirty());
        a.file_event(&winit::event::WindowEvent::DroppedFile(file))
            .expect("drop dispatched");
        typed(&mut a, "No\n");
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            Geometry::Point([9.0, 8.0, 7.0])
        ));
        assert!(!a.is_dirty());
        std::fs::remove_dir_all(d).unwrap();
    }
    #[cfg(feature = "exact")]
    #[test]
    fn b6_step_drop_opens_exact_solid_as_new_model() {
        let d = scratch("step");
        let step = d.join("圆 柱.step");
        let mut source = app();
        source
            .history
            .add(
                &mut source.scene.doc,
                Geometry::Solid(crate::exact::Source::Recipe(
                    r#"{"kind":"cylinder","radius":2,"height":4}"#.into(),
                )),
            )
            .unwrap();
        source.scene.rebuild();
        source.scene.selected = vec![0];
        source.exchange("export", Some(step.clone())).unwrap();
        let mut a = app();
        a.file_event(&winit::event::WindowEvent::DroppedFile(step))
            .expect("drop dispatched");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        let authority = a.history.authority.as_ref().unwrap();
        let ids = authority.doc.object_ids();
        let o = authority.doc.object(ids[0]).unwrap();
        let m = o.master.as_ref().expect("exact master required");
        assert_eq!(
            m.summary["face_types"],
            serde_json::json!({"PLANE":2,"CYLINDER":1})
        );
        assert_eq!(m.summary["airtight"], serde_json::Value::Bool(true));
        let volume = m.summary["volume"].as_f64().unwrap();
        assert!((volume - std::f64::consts::PI * 16.0).abs() < 1e-9);
        // Today's app delivers the file as Open: a new Untitled model, nothing to Undo.
        assert!(!a.is_dirty() && a.doc_file().is_none());
        assert!(!a.history.authority.as_ref().unwrap().doc.can_undo());
        std::fs::remove_dir_all(d).unwrap();
    }

    /// RT-07 (MEASURED file_commands.write_document): SaveAs .3dm writes an interchange
    /// copy; the document keeps its own .narwhal file, so a later Save goes there.
    #[test]
    fn rt07_saveas_3dm_is_a_copy_and_save_keeps_the_project() {
        let d = scratch("rt07");
        let project = d.join("p.narwhal");
        let copy = d.join("copy.3dm");
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        typed(&mut a, "Line\n0,1,0\n1,1,0\n");
        typed(&mut a, &format!("SaveAs {}\n", project.display()));
        assert!(!a.is_dirty(), "{}", last(&a));
        typed(&mut a, "Line\n0,2,0\n1,2,0\n");
        assert!(a.is_dirty());
        typed(&mut a, &format!("SaveAs {}\n", copy.display()));
        assert!(
            last(&a).contains("the model's own file is unchanged"),
            "{}",
            last(&a)
        );
        assert!(
            a.is_dirty(),
            "an interchange copy does not save the document"
        );
        typed(&mut a, "Line\n0,3,0\n1,3,0\n");
        typed(&mut a, "Save\n");
        assert!(!a.is_dirty(), "{}", last(&a));
        let count = |p: &std::path::Path| {
            let mut b = app();
            b.request_file(p.to_path_buf());
            b.scene.doc.objects.len()
        };
        assert_eq!(count(&project), 4, "Save went to the project");
        assert_eq!(count(&copy), 3, "the copy is unchanged by Save");
        std::fs::remove_dir_all(d).unwrap();
    }

    /// RT-06: a startup foreign file is imported (not read as .3dm); an unsupported or
    /// broken one is an error the caller turns into a failed run.
    #[test]
    fn rt06_startup_file_imports_or_fails_loudly() {
        let d = scratch("rt06");
        let svg = d.join("line.svg");
        std::fs::write(
            &svg,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><line x1="0" y1="0" x2="50" y2="50" stroke="black"/></svg>"#,
        )
        .unwrap();
        assert_eq!(classify(&svg), Ok(Kind::Import));
        let mut a = app();
        a.startup_import(svg).expect("imported");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        let mut b = app();
        let e = b.startup_import(d.join("x.exe")).unwrap_err();
        assert!(
            e.contains("unsupported file type") && e.contains("Import takes"),
            "{e}"
        );
        assert_eq!(last(&b), e, "shown on the command line");
        let broken = d.join("broken.svg");
        std::fs::write(&broken, b"not svg").unwrap();
        assert!(b.startup_import(broken).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }
}
