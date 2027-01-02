// SPDX-License-Identifier: GPL-3.0-or-later
//! The file choosers of the file commands, exactly as today's app asks them
//! (MEASURED narwhal3d/file_commands.py, import_commands.py, export_commands.py,
//! commands.py PictureCmd, picture.py): the same titles, filter rows in the same
//! order, and the same starting folder / file name. The chooser itself is the
//! desktop's (rfd) in a `dialogs` build; tests install their own [`Chooser`].
use super::App;
use std::path::{Path, PathBuf};

/// The native project extension (file_commands.EXT).
pub const PROJECT_EXT: &str = "narwhal";

/// One chooser request: what today's app passes to `filedialog.ask_open_path` /
/// `ask_save_path`.
#[derive(Clone, Debug, PartialEq)]
pub struct FileRequest {
    pub title: String,
    /// Open (pick an existing file) or Save (name a destination).
    pub open: bool,
    /// `(description, extensions without dots)`, in the order shown.
    pub filters: Vec<(String, Vec<String>)>,
    /// The folder the chooser starts in.
    pub start_dir: PathBuf,
    /// The proposed file name (Save choosers).
    pub file_name: Option<String>,
}

/// Answers a [`FileRequest`]: `None` is Cancel.
pub type Chooser = Box<dyn FnMut(&FileRequest) -> Option<PathBuf>>;

fn row(name: &str, exts: &[&str]) -> (String, Vec<String>) {
    (
        name.to_string(),
        exts.iter().map(|e| e.to_string()).collect(),
    )
}

/// import_commands.FORMATS: what Open (as a new model) and Import read.
pub const IMPORT_FORMATS: [&str; 11] = [
    "narwhal", "3dm", "step", "stp", "dxf", "svg", "cdr", "pdf", "ai", "obj", "stl",
];

/// file_commands.OpenCmd.begin's filters.
pub fn open_filters() -> Vec<(String, Vec<String>)> {
    vec![
        row("Supported files", &IMPORT_FORMATS),
        row("Narwhal 3D Projects", &[PROJECT_EXT]),
        row("3DM Interchange", &["3dm"]),
    ]
}

/// file_commands._ask_save_path's filters: the project, then the `.3dm` row of
/// export_commands.EXPORT_FILTERS (an interchange copy).
pub fn save_filters() -> Vec<(String, Vec<String>)> {
    vec![
        row("Narwhal 3D Projects", &[PROJECT_EXT]),
        row("3DM Models", &["3dm"]),
    ]
}

/// import_commands.IMPORT_FILTERS (the `*.NARWHAL` glob is the same extension:
/// choosers here match extensions without regard to case).
pub fn import_filters() -> Vec<(String, Vec<String>)> {
    vec![
        row("All supported", &IMPORT_FORMATS),
        row("Native projects", &[PROJECT_EXT]),
        row("3D model", &["3dm"]),
        row("CorelDRAW", &["cdr"]),
        row("STEP", &["step", "stp"]),
        row("AutoCAD DXF", &["dxf"]),
        row("SVG", &["svg"]),
        row("PDF / Adobe Illustrator", &["pdf", "ai"]),
        row("Wavefront OBJ", &["obj"]),
        row("STL", &["stl"]),
    ]
}

/// export_commands.EXPORT_FILTERS, and OURS: IGES (#969).
pub fn export_filters() -> Vec<(String, Vec<String>)> {
    vec![
        row("3DM Models", &["3dm"]),
        row("STEP", &["step", "stp"]),
        row("IGES", &["igs", "iges"]),
        row("STL (Stereolithography)", &["stl"]),
        row("Wavefront OBJ", &["obj"]),
        row("AutoCAD DXF", &["dxf"]),
        row("CorelDRAW 2015/X7", &["cdr"]),
        row("Adobe Illustrator", &["ai"]),
        row("PDF", &["pdf"]),
        row("SVG", &["svg"]),
    ]
}

/// picture.FILTERS.
pub fn picture_filters() -> Vec<(String, Vec<String>)> {
    vec![row(
        "Images and PDF (PNG, JPEG, PDF)",
        &["png", "jpg", "jpeg", "pdf"],
    )]
}

/// filedialog.start_dir: the current file's folder, else the home folder.
pub fn start_dir(path: Option<&Path>) -> PathBuf {
    if let Some(d) = path
        .and_then(Path::parent)
        .filter(|d| !d.as_os_str().is_empty() && d.is_dir())
    {
        return d.to_path_buf();
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl App {
    /// The document's own file (a `.narwhal` project), if it has one.
    pub(crate) fn doc_file(&self) -> Option<PathBuf> {
        self.history
            .authority
            .as_ref()
            .and_then(|a| a.doc.path().map(Path::to_path_buf))
    }

    /// Asks `req` with the installed chooser (tests) or the session's `file_chooser`
    /// (the desktop's): a path, Cancel, or no chooser at all (Python filedialog OK /
    /// CANCEL / UNAVAILABLE).
    pub(crate) fn choose_full(&mut self, req: FileRequest) -> super::Chosen {
        if let Some(c) = self.chooser.as_mut() {
            return match c(&req) {
                Some(p) => super::Chosen::Path(p),
                None => super::Chosen::Cancelled,
            };
        }
        let filters: Vec<(&str, Vec<&str>)> = req
            .filters
            .iter()
            .map(|(n, e)| (n.as_str(), e.iter().map(String::as_str).collect()))
            .collect();
        let filters: Vec<(&str, &[&str])> =
            filters.iter().map(|(n, e)| (*n, e.as_slice())).collect();
        let start = match &req.file_name {
            Some(n) => req.start_dir.join(n),
            None => req.start_dir.clone(),
        };
        let chosen = (self.file_chooser)(!req.open, &req.title, &start, &filters);
        // The system chooser was a separate window: the main window takes the keyboard
        // back when it closes (without a window manager nothing returns it).
        self.refocus = true;
        chosen
    }

    /// [`App::choose_full`] where "no chooser" counts as Cancel. `None`: cancelled.
    pub(crate) fn choose(&mut self, req: FileRequest) -> Option<PathBuf> {
        match self.choose_full(req) {
            super::Chosen::Path(p) => Some(p),
            _ => None,
        }
    }

    /// file_commands._ask_save_path: starts at the document's file, else the name an
    /// opened interchange file suggested, else `<home>/Untitled.narwhal`.
    pub(crate) fn save_request(&self, title: &str) -> FileRequest {
        let start = self
            .doc_file()
            .or_else(|| self.history.authority.as_ref()?.suggested.clone())
            .unwrap_or_else(|| start_dir(None).join("Untitled.narwhal"));
        FileRequest {
            title: title.to_string(),
            open: false,
            filters: save_filters(),
            start_dir: start
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| start_dir(None)),
            file_name: start.file_name().map(|n| n.to_string_lossy().into_owned()),
        }
    }

    /// ViewCaptureToFile's chooser (#1799; OURS: starts at `View.png` beside the document).
    pub(crate) fn capture_request(&self) -> FileRequest {
        FileRequest {
            title: "Capture View to File".to_string(),
            open: false,
            filters: vec![row("PNG Images", &["png"])],
            start_dir: start_dir(self.doc_file().as_deref()),
            file_name: Some("View.png".to_string()),
        }
    }

    /// The chooser a file command asks when it has no typed path (`None`: it asks none).
    pub(crate) fn command_request(&self, word: &str) -> Option<FileRequest> {
        let doc = self.doc_file();
        let (title, open, filters, file_name) = match word {
            "open" => ("Open", true, open_filters(), None),
            "import" => ("Import", true, import_filters(), None),
            // OURS: Insert is native-only; it reads what Import reads as a document.
            "insert" => (
                "Insert",
                true,
                vec![row("Narwhal 3D Projects and 3DM", &[PROJECT_EXT, "3dm"])],
                None,
            ),
            "readviewportsfromfile" => (
                "Read Viewports from File",
                true,
                vec![row("Narwhal 3D Projects and 3DM", &[PROJECT_EXT, "3dm"])],
                None,
            ),
            "importannotationstyles" => (
                "Import Annotation Styles",
                true,
                vec![row("3DM Models", &["3dm"])],
                None,
            ),
            "picture" => ("Picture", true, picture_filters(), None),
            "export" => {
                // export_commands: <folder>/<document title stem>.3dm
                let stem = doc
                    .as_deref()
                    .and_then(Path::file_stem)
                    .map_or_else(|| "Untitled".to_string(), |s| s.to_string_lossy().into());
                (
                    "Export",
                    false,
                    export_filters(),
                    Some(format!("{stem}.3dm")),
                )
            }
            _ => return None,
        };
        Some(FileRequest {
            title: title.to_string(),
            open,
            filters,
            start_dir: start_dir(doc.as_deref()),
            file_name,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::app::tests::{app, last, typed};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// An app whose choosers answer from `answers` in turn (None = Cancel) and record
    /// every request.
    pub(crate) fn chooser_app(
        answers: Vec<Option<PathBuf>>,
    ) -> (App, Rc<RefCell<Vec<FileRequest>>>) {
        let mut a = app();
        let asked = Rc::new(RefCell::new(Vec::new()));
        let log = asked.clone();
        let mut answers = answers.into_iter();
        a.dialogs = true;
        a.chooser = Some(Box::new(move |r: &FileRequest| {
            log.borrow_mut().push(r.clone());
            answers.next().flatten()
        }));
        (a, asked)
    }

    fn names(f: &[(String, Vec<String>)]) -> Vec<&str> {
        f.iter().map(|(n, _)| n.as_str()).collect()
    }

    pub(crate) fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nw-choose-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// D01/D04: every file command's chooser lists today's app's rows, in order: the
    /// project format is selectable in Open and Save, and Import/Export offer every
    /// format the typed route takes.
    #[test]
    fn choosers_offer_todays_filters() {
        let (mut a, asked) = chooser_app(vec![None; 6]);
        for cmd in ["Open", "Save", "SaveAs", "Import", "Export", "Picture"] {
            if cmd == "Export" {
                // Export asks for objects first when nothing is selected.
                typed(&mut a, "Point\n0,0,0\nSelAll\n");
            }
            typed(&mut a, &format!("{cmd}\n"));
        }
        let r = asked.borrow();
        let titles: Vec<&str> = r.iter().map(|q| q.title.as_str()).collect();
        assert_eq!(
            titles,
            ["Open", "Save", "Save As", "Import", "Export", "Picture"]
        );
        assert_eq!(
            names(&r[0].filters),
            ["Supported files", "Narwhal 3D Projects", "3DM Interchange"]
        );
        assert!(r[0].filters[0].1.contains(&"narwhal".to_string()));
        assert!(r[0].filters[0].1.contains(&"step".to_string()));
        assert!(r[0].open && r[3].open && r[5].open);
        assert!(!r[1].open && !r[2].open && !r[4].open);
        assert_eq!(names(&r[1].filters), ["Narwhal 3D Projects", "3DM Models"]);
        assert_eq!(r[1].filters[0].1, ["narwhal"]);
        assert_eq!(r[1].file_name.as_deref(), Some("Untitled.narwhal"));
        assert_eq!(r[2].filters, r[1].filters);
        assert_eq!(r[3].filters.len(), 10);
        for ext in [
            "cdr", "dxf", "svg", "pdf", "ai", "step", "stl", "obj", "3dm", "narwhal",
        ] {
            assert!(r[3].filters[0].1.contains(&ext.to_string()), "{ext}");
        }
        assert_eq!(r[4].filters.len(), 10);
        assert_eq!(r[4].file_name.as_deref(), Some("Untitled.3dm"));
        assert_eq!(r[5].filters[0].1, ["png", "jpg", "jpeg", "pdf"]);
    }

    /// Cancel leaves the path, dirty state and contents unchanged.
    #[test]
    fn cancelled_choosers_change_nothing() {
        let (mut a, _) = chooser_app(vec![None; 4]);
        typed(&mut a, "Point\n1,2,3\n");
        assert!(a.is_dirty());
        for cmd in ["Save", "SaveAs", "Export", "Import"] {
            typed(&mut a, &format!("SelAll\n{cmd}\n"));
            assert!(last(&a).contains("cancelled"), "{cmd}: {}", last(&a));
        }
        assert!(a.is_dirty());
        assert!(a.doc_file().is_none());
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    /// The Save chooser starts at the document's own file once it has one.
    #[test]
    fn save_chooser_starts_at_the_document_file() {
        let d = scratch("start");
        let project = d.join("part.narwhal");
        let (mut a, asked) = chooser_app(vec![Some(project.clone()), None]);
        typed(&mut a, "Point\n1,2,3\n");
        typed(&mut a, "Save\n");
        assert_eq!(a.doc_file().as_deref(), Some(project.as_path()));
        typed(&mut a, "SaveAs\n");
        let r = asked.borrow();
        assert_eq!(r[1].start_dir, d);
        assert_eq!(r[1].file_name.as_deref(), Some("part.narwhal"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// RT-07 (MEASURED file_commands.write_document / OpenCmd._open): a .3dm is never the
    /// document's own file. Saving an Untitled model to .3dm writes the interchange copy
    /// and leaves it Untitled and unsaved; an opened .3dm is Untitled, unmodified, and
    /// its first Save proposes <stem>.narwhal.
    #[test]
    fn rt07_untitled_and_opened_3dm_save_like_todays_app() {
        let d = scratch("rt07u");
        let copy = d.join("part.3dm");
        let (mut a, asked) = chooser_app(vec![None]);
        typed(&mut a, "Point\n1,2,3\n");
        typed(&mut a, &format!("Save {}\n", copy.display()));
        assert!(
            last(&a).contains("the model's own file is unchanged"),
            "{}",
            last(&a)
        );
        assert!(a.is_dirty() && a.doc_file().is_none());
        assert!(copy.exists());
        // Open the .3dm: Untitled, clean, no Undo back.
        typed(&mut a, &format!("Open {}\nNo\n", copy.display()));
        assert!(last(&a).starts_with("Opened"), "{}", last(&a));
        assert!(!a.is_dirty() && a.doc_file().is_none());
        assert_eq!(a.scene.doc.objects.len(), 1);
        // Modify, Save: asks for a project name starting at <stem>.narwhal (Cancel here).
        typed(&mut a, "Point\n4,5,6\n");
        typed(&mut a, "Save\n");
        let r = asked.borrow();
        assert_eq!(r[0].title, "Save");
        assert_eq!(r[0].file_name.as_deref(), Some("part.narwhal"));
        assert_eq!(r[0].start_dir, d);
        drop(r);
        assert!(last(&a).starts_with("Save cancelled"), "{}", last(&a));
        // A .3dm Save never touches the opened .3dm's own content.
        let before = std::fs::read(&copy).unwrap();
        assert!(a.is_dirty());
        assert_eq!(std::fs::read(&copy).unwrap(), before);
        // Typed project Save adopts it.
        let project = d.join("part.narwhal");
        typed(&mut a, &format!("Save {}\n", project.display()));
        assert_eq!(a.doc_file().as_deref(), Some(project.as_path()));
        assert!(!a.is_dirty());
        // No extension: the project; another extension: refused, nothing written.
        typed(&mut a, &format!("SaveAs {}\n", d.join("bare").display()));
        assert!(d.join("bare.narwhal").exists(), "{}", last(&a));
        typed(&mut a, &format!("SaveAs {}\n", d.join("x.step").display()));
        assert!(
            last(&a).contains("saving as .step is not implemented"),
            "{}",
            last(&a)
        );
        assert!(!d.join("x.step").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// D03/D06/D12: Open of an import format (the chooser, a typed path, a drop or a
    /// second instance) opens it as a NEW Untitled model -- unmodified, no Undo back to
    /// the previous document, after the unsaved-changes question.
    #[test]
    fn open_of_a_foreign_file_is_a_new_untitled_model() {
        let d = scratch("foreign");
        let svg = d.join("sketch.svg");
        std::fs::write(
            &svg,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><line x1="0" y1="0" x2="50" y2="50" stroke="black"/></svg>"#,
        )
        .unwrap();
        let (mut a, asked) = chooser_app(vec![Some(svg.clone())]);
        typed(&mut a, "Point\n1,2,3\n");
        typed(&mut a, "Open\n");
        assert!(
            last(&a).starts_with("Save changes to Untitled?"),
            "{}",
            last(&a)
        );
        typed(&mut a, "No\n");
        assert_eq!(
            asked.borrow().len(),
            1,
            "the Open chooser after the question"
        );
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", last(&a));
        assert!(matches!(
            a.scene.doc.objects[0].geometry,
            crate::document::Geometry::Curve(_)
        ));
        assert!(!a.is_dirty() && a.doc_file().is_none());
        assert!(!a.history.authority.as_ref().unwrap().doc.can_undo());
        assert_eq!(
            a.history.authority.as_ref().unwrap().suggested,
            Some(d.join("sketch.narwhal"))
        );
        // A drop delivers the same Open (replace, guarded).
        typed(&mut a, "Point\n1,2,3\n");
        a.request_file(svg.clone());
        assert!(last(&a).starts_with("Save changes"), "{}", last(&a));
        typed(&mut a, "No\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert!(!a.is_dirty());
        // Missing: refused, document unchanged.
        a.request_file(d.join("gone.svg"));
        assert!(last(&a).contains("no such file"), "{}", last(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// D08: Open and project Save add to the shared recent list (newest first, once
    /// each); a .3dm copy does not. File > Recent File lists them and a row opens it;
    /// a file that no longer exists is not listed.
    #[test]
    fn recent_files_follow_open_and_save_and_the_menu_opens_them() {
        let d = scratch("recent");
        let (mut a, _) = chooser_app(vec![]);
        a.recent_store = Some(d.join("data").join("recent.json"));
        let (p1, p2, c) = (
            d.join("one.narwhal"),
            d.join("two.narwhal"),
            d.join("c.3dm"),
        );
        typed(&mut a, "Point\n1,2,3\n");
        typed(&mut a, &format!("Save {}\n", p1.display()));
        typed(&mut a, &format!("SaveAs {}\n", c.display()));
        typed(&mut a, &format!("SaveAs {}\n", p2.display()));
        assert_eq!(a.recent_files(), [p2.clone(), p1.clone()]);
        typed(&mut a, &format!("Open {}\n", p1.display()));
        assert_eq!(a.recent_files(), [p1.clone(), p2.clone()]);
        typed(&mut a, &format!("Open {}\n", c.display()));
        assert_eq!(a.recent_files()[0], c, "an opened .3dm joins the list");
        std::fs::remove_file(&p2).unwrap();
        assert_eq!(a.recent_files(), [c.clone(), p1.clone()]);
        // The menu: today's app's Recent File submenu, a row runs Open "<path>".
        a.enable_chrome().unwrap();
        a.refresh_recent_menu();
        let menus = a.hud.chrome.as_ref().unwrap().menus().to_vec();
        let file = &menus
            .iter()
            .find(|(t, _)| t == "File")
            .expect("File menu")
            .1;
        let rows = file
            .iter()
            .find_map(|r| match r {
                narwhal_host_chrome::content::MenuRow::Submenu { label, rows, .. }
                    if label == narwhal_host_chrome::RECENT_FILES_LABEL =>
                {
                    Some(rows.clone())
                }
                _ => None,
            })
            .expect("File > Recent File");
        let labels: Vec<&str> = rows.iter().map(|r| r.label()).collect();
        assert_eq!(labels, ["c.3dm", "one.narwhal"]);
        let narwhal_host_chrome::content::MenuRow::Item {
            command: Some(cmd), ..
        } = &rows[1]
        else {
            panic!("a command row")
        };
        a.run_chrome_command(cmd);
        assert_eq!(a.doc_file().as_deref(), Some(p1.as_path()), "{}", last(&a));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// D07 (MEASURED file_commands.IncrementalSaveCmd): numbered copies beside the file,
    /// never overwriting one; the document keeps its file and its unsaved state.
    #[test]
    fn incremental_save_writes_numbered_copies() {
        let d = scratch("incr");
        let (mut a, _) = chooser_app(vec![]);
        typed(&mut a, "Point\n1,2,3\n");
        typed(&mut a, "IncrementalSave\n");
        assert!(last(&a).contains("save the model first"), "{}", last(&a));
        let p = d.join("part.narwhal");
        typed(&mut a, &format!("Save {}\n", p.display()));
        typed(&mut a, "Point\n4,5,6\n");
        std::fs::write(d.join("part 002.narwhal"), b"keep").unwrap();
        typed(&mut a, "IncrementalSave\n");
        let first = d.join("part 001.narwhal");
        assert_eq!(
            last(&a),
            format!(
                "IncrementalSave: saved copy {} -- the current model is unchanged",
                first.display()
            )
        );
        typed(&mut a, "IncrementalSave\n");
        assert!(last(&a).contains("part 003.narwhal"), "{}", last(&a));
        assert_eq!(std::fs::read(d.join("part 002.narwhal")).unwrap(), b"keep");
        assert_eq!(a.doc_file().as_deref(), Some(p.as_path()));
        assert!(a.is_dirty(), "a copy does not save the document");
        let copy = narwhal_host_document::Document::open_narwhal(&first).unwrap();
        assert_eq!(copy.object_ids().len(), 2);
        let leftovers = std::fs::read_dir(&d)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".narwhal-incremental")
            })
            .count();
        assert_eq!(leftovers, 0, "no temporary file remains");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// SaveACopy: a date/time-stamped copy beside the file; the document keeps its file
    /// and its unsaved state, and the copy holds the unsaved objects too.
    #[test]
    fn save_a_copy_writes_a_stamped_copy() {
        let d = scratch("saveacopy");
        let (mut a, _) = chooser_app(vec![]);
        typed(&mut a, "Point\n1,2,3\n");
        typed(&mut a, "SaveACopy\n");
        assert!(last(&a).contains("save the model first"), "{}", last(&a));
        let p = d.join("part.narwhal");
        typed(&mut a, &format!("Save {}\n", p.display()));
        typed(&mut a, "Point\n4,5,6\n");
        typed(&mut a, "SaveACopy\n");
        assert!(
            last(&a).starts_with("SaveACopy: saved copy "),
            "{}",
            last(&a)
        );
        let copies: Vec<PathBuf> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("part 2")
            })
            .collect();
        assert_eq!(copies.len(), 1, "{copies:?}");
        assert_eq!(a.doc_file().as_deref(), Some(p.as_path()));
        assert!(a.is_dirty(), "a copy does not save the document");
        let copy = narwhal_host_document::Document::open_narwhal(&copies[0]).unwrap();
        assert_eq!(copy.object_ids().len(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stamped_names_carry_the_utc_date_and_time_and_never_collide() {
        use crate::app::file_entry::stamped_name;
        // 2026-12-28 13:05:09 UTC; 2000-02-29 00:00:00 UTC.
        assert_eq!(
            stamped_name("part.narwhal", 1_798_463_109, &[]),
            "part 2026-12-28 13-05-09.narwhal"
        );
        assert_eq!(
            stamped_name("a.narwhal", 951_782_400, &[]),
            "a 2000-02-29 00-00-00.narwhal"
        );
        let taken = vec![
            "a 2000-02-29 00-00-00.narwhal".to_string(),
            "A 2000-02-29 00-00-00 2.NARWHAL".to_string(),
        ];
        assert_eq!(
            stamped_name("a.narwhal", 951_782_400, &taken),
            "a 2000-02-29 00-00-00 3.narwhal"
        );
    }
}
