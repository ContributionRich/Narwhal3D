// SPDX-License-Identifier: GPL-3.0-or-later
//! The Library panel's host side, through the library engine (`native/library_core`,
//! the one store the Blender host uses too: JSON request on stdin, protocol
//! "narwhal-library-core 1"). No other storage and no fallback: when the engine is
//! missing the panel says so.
//!
//! * the catalog fills the panel ([`App::library_refresh`]);
//! * pressing a tile and releasing it over a view places the asset there: its own
//!   origin lands on the active construction plane under the pointer (OURS); releasing
//!   it back over the panel inserts it as stored. Either is ONE Undo step (the same
//!   exact import Import uses: STEP as OCCT masters, .3dm / .narwhal as loose objects);
//! * each tile shows the asset's stored thumbnail PNG (registered with the painter);
//! * the search box re-reads the catalog with the engine's query (name, category,
//!   tags -- the Blender host's search);
//! * "Add current file" stores the saved document file in the filtered category
//!   (Uncategorized for All), with the file's own preview image as its thumbnail
//!   (OURS: a plain grey tile when the file has none -- the engine requires one).
//!
//! Engine: `NARWHAL_LIBRARY_CORE`, else `runtime/linux-x86_64/bin` (packaged), else
//! `native/library_core/target/release`. Library folder: `NARWHAL_LIBRARY_ROOT`, else
//! `$XDG_DATA_HOME/Narwhal3D/library` (absolute only) or `~/.local/share/...`; on
//! Windows `%LOCALAPPDATA%\Narwhal3D\library` (OURS)
//! (MEASURED narwhal3d/native_library.py `binary`, `default_root`).

use super::{App, Changed};
use narwhal_host_chrome::{Action as ChromeAction, LibraryAsset};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const PROTOCOL: &str = "narwhal-library-core 1";

/// A Library insert being read and placed on a worker.
pub(super) struct LibraryJob {
    name: String,
    path: PathBuf,
    point: Option<[f64; 3]>,
    plane: [[f64; 3]; 4],
    /// `App::generation` at the drop: a job for a document since replaced is dropped.
    generation: u64,
    /// The placed objects, and their display tessellated on the worker at the scale the
    /// commit's display update uses (the UI thread then only assembles and uploads).
    result: std::sync::mpsc::Receiver<
        Result<
            (
                narwhal_host_document::PreparedInsert,
                crate::exact::Prepared,
            ),
            String,
        >,
    >,
}

/// Library asset files (Python `library_geometry.SUPPORTED_FILTERS` subset the
/// native document reads).
const LIBRARY_ASSET_FILTERS: &[(&str, &[&str])] = &[
    ("the reference application 3D Models", &["3dm"]),
    ("STEP (*.step, *.stp)", &["step", "stp"]),
];
/// Library packages (Python `_package`).
const LIBRARY_PACKAGE_FILTERS: &[(&str, &[&str])] = &[("Narwhal library", &["narwhallib"])];

/// The library engine executable, if one is present.
pub(super) fn engine() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NARWHAL_LIBRARY_CORE") {
        return Some(PathBuf::from(p)).filter(|p| p.is_file());
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let name = if cfg!(windows) {
        "narwhal-library-core.exe"
    } else {
        "narwhal-library-core"
    };
    // A packaged host: the engine is a component beside the executable.
    let exe = std::env::current_exe().ok();
    if let Some(p) = crate::packaged::sibling(exe.as_deref(), name) {
        return Some(p);
    }
    let platform = if cfg!(windows) {
        "windows-x86_64"
    } else {
        "linux-x86_64"
    };
    [
        root.join("runtime").join(platform).join("bin").join(name),
        root.join("native/library_core/target/release").join(name),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// The library folder.
pub(super) fn library_root() -> PathBuf {
    library_root_in(cfg!(windows), |name| std::env::var_os(name))
}

/// [`library_root`] for one platform and environment. Windows has no `HOME`: there the
/// folder is the per-user local application data, `%LOCALAPPDATA%\Narwhal3D\library`
/// (else `%USERPROFILE%\AppData\Local\...`), the Windows place for per-user files that
/// stay on this machine (OURS: local, not roaming -- a library can be large).
fn library_root_in(windows: bool, var: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    let var = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(p) = var("NARWHAL_LIBRARY_ROOT") {
        return p;
    }
    let base = if windows {
        var("LOCALAPPDATA").unwrap_or_else(|| {
            var("USERPROFILE")
                .unwrap_or_default()
                .join("AppData")
                .join("Local")
        })
    } else {
        var("XDG_DATA_HOME")
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| var("HOME").unwrap_or_default().join(".local/share"))
    };
    base.join("Narwhal3D").join("library")
}

/// One engine request; Ok(the result) or Err(the engine's reason).
pub(super) fn request(op: &str, mut args: Value) -> Result<Value, String> {
    let exe = engine().ok_or(
        "Library engine is unavailable (build native/library_core, or set NARWHAL_LIBRARY_CORE)",
    )?;
    let version = Command::new(&exe)
        .arg("--version")
        .output()
        .map_err(|e| format!("Library engine failed: {e}"))?;
    if String::from_utf8_lossy(&version.stdout).trim() != PROTOCOL {
        return Err("Unsupported Library engine protocol".into());
    }
    args["op"] = json!(op);
    args["root"] = json!(library_root().to_string_lossy());
    let mut child = Command::new(&exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Library engine failed: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("Library engine failed: no stdin")?
        .write_all(args.to_string().as_bytes())
        .map_err(|e| format!("Library engine failed: {e}"))?;
    let out = child
        .wait_with_output()
        .map_err(|e| format!("Library engine failed: {e}"))?;
    let reply: Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("Library engine failed: {e}"))?;
    if reply["ok"] == json!(true) {
        Ok(reply["result"].clone())
    } else {
        Err(reply["error"]
            .as_str()
            .unwrap_or("Library engine rejected the operation")
            .to_string())
    }
}

fn redraw() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

/// A plain grey 64 x 64 PNG (OURS: the thumbnail of a file with no preview image).
fn grey_thumbnail() -> Vec<u8> {
    let (w, h) = (64u32, 64u32);
    let px = vec![200u8; (w * h * 4) as usize];
    crate::document::encode_png(w, h, &px).unwrap_or_default()
}

impl App {
    /// Re-reads the catalog into the panel (the status says why when it cannot).
    pub(super) fn library_refresh(&mut self) {
        self.library_loaded = true;
        let p = &mut self.hud.chrome_state.library;
        let query = p.query.clone();
        match request("catalog", json!({ "query": query })) {
            Ok(v) => {
                p.categories = v["categories"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|c| {
                                (
                                    c["id"].as_str().unwrap_or("").to_string(),
                                    c["name"].as_str().unwrap_or("").to_string(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                p.assets = v["assets"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|x| LibraryAsset {
                                id: x["id"].as_str().unwrap_or("").to_string(),
                                name: x["name"].as_str().unwrap_or("").to_string(),
                                category_id: x["category_id"].as_str().unwrap_or("").to_string(),
                                source_file: x["source_file"].as_str().unwrap_or("").to_string(),
                                thumbnail: x["thumbnail"].as_str().unwrap_or("").to_string(),
                                image: None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if p.category.is_some_and(|k| k >= p.categories.len()) {
                    p.category = None;
                }
                self.library_thumbnails();
            }
            Err(e) => p.status = e,
        }
    }

    /// A Library action from the chrome (None: not one).
    pub(super) fn library_action(&mut self, a: &ChromeAction) -> Option<Changed> {
        match a {
            ChromeAction::LibraryNextCategory => {
                self.library_refresh();
                self.hud.chrome_state.library.next_category();
                Some(redraw())
            }
            ChromeAction::LibrarySearchFocus(on) => {
                self.hud.chrome_state.library.search_focused = *on;
                Some(redraw())
            }
            ChromeAction::LibraryInsert(id) => {
                // Pressed: the release decides (a view places it, the panel inserts).
                self.library_drag = Some(id.clone());
                self.library_ui = LibUi {
                    press: self.cursor,
                    ..Default::default()
                };
                self.hud.chrome_state.library.tooltip = None;
                self.hud.chrome_state.library.status =
                    "Release over a view to place it there".into();
                Some(redraw())
            }
            ChromeAction::LibraryMenu(m) => {
                let st = &mut self.hud.chrome_state;
                let reopen = st.library.menu.as_ref() != Some(m) || !st.dropdown_open;
                st.library.menu = reopen.then(|| m.clone());
                st.dropdown_open = reopen;
                Some(redraw())
            }
            ChromeAction::LibraryForm(c) => Some(self.library_form_control(*c)),
            ChromeAction::LibraryAddCurrent => {
                let msg = self.library_add_current();
                self.library_refresh();
                self.hud.chrome_state.library.status = match msg {
                    Ok(m) | Err(m) => m,
                };
                Some(redraw())
            }
            _ => None,
        }
    }

    /// Row `k` of the open Library dropdown: a menu row, a form category, or the
    /// category filter (None: not the Library's).
    pub(super) fn library_dropdown_pick(&mut self, k: usize) -> Option<Changed> {
        use narwhal_host_chrome::panels::library::MenuOp;
        let lib = &mut self.hud.chrome_state.library;
        if let Some(menu) = lib.menu.take() {
            let rows = lib.menu_rows(&menu);
            let asset = match &menu {
                narwhal_host_chrome::panels::library::LibMenu::Asset(id) => Some(id.clone()),
                _ => None,
            };
            let Some((_, op)) = rows.into_iter().nth(k) else {
                return Some(redraw());
            };
            let msg: Result<String, String> = match op {
                MenuOp::OpenForm(mode) => {
                    lib.open_form(mode, asset.as_deref(), None);
                    Ok(String::new())
                }
                MenuOp::ChooseAssetFile => self.library_choose_asset_file(),
                MenuOp::AddCurrentFile => {
                    let m = self.library_add_current();
                    self.library_refresh();
                    m
                }
                MenuOp::PackageImport { replace } => {
                    return Some(self.library_package_ask(false, replace, false))
                }
                MenuOp::PackageExport { current } => {
                    return Some(self.library_package_ask(true, false, current))
                }
                MenuOp::Insert(id) => return Some(self.library_place(&id, None)),
                MenuOp::RefreshPreview(id) => self.library_refresh_preview(&id),
            };
            match msg {
                Ok(m) if m.is_empty() => {}
                Ok(m) | Err(m) => self.hud.chrome_state.library.status = m,
            }
            return Some(redraw());
        }
        if let Some(f) = lib.form.as_mut() {
            if let Some((id, _)) = lib.categories.get(k) {
                f.category = id.clone();
            }
            return Some(redraw());
        }
        lib.category = k.checked_sub(1).filter(|c| *c < lib.categories.len());
        self.library_refresh();
        Some(redraw())
    }

    /// A press on a form control.
    fn library_form_control(
        &mut self,
        c: narwhal_host_chrome::panels::library::FormControl,
    ) -> Changed {
        use narwhal_host_chrome::panels::library::{FormControl as C, FormMode};
        let st = &mut self.hud.chrome_state;
        match c {
            C::Name => {
                if let Some(f) = st.library.form.as_mut() {
                    f.focused = true;
                }
            }
            C::Category => {
                st.library.menu = None;
                st.dropdown_open = !st.dropdown_open;
            }
            C::NewCategory => st.library.open_form(FormMode::CreateCategory, None, None),
            C::Cancel => st.library.close_form(),
            C::Submit => {
                let r = self.library_submit();
                let lib = &mut self.hud.chrome_state.library;
                match r {
                    Ok(m) => {
                        lib.status = m;
                    }
                    Err(e) => lib.status = e,
                }
            }
        }
        redraw()
    }

    /// Submit the open form (Python `submit_form`): the engine mutates the catalog;
    /// success closes the form and re-reads it, failure keeps the form and says why.
    pub(super) fn library_submit(&mut self) -> Result<String, String> {
        use narwhal_host_chrome::panels::library::FormMode as M;
        let Some(f) = self.hud.chrome_state.library.form.clone() else {
            return Ok(String::new());
        };
        let name = f.name.text();
        if matches!(f.mode, M::Capture | M::Import) && self.runner.active_name().is_some() {
            return Err("Finish the current command before adding assets".into());
        }
        let need_name = f.mode.shows_name_field();
        if need_name && name.trim().is_empty() {
            return Err("Enter a name first".into());
        }
        let r = match f.mode {
            M::Capture => self.library_capture(&name, &f.category),
            M::Import => {
                let src = f.source.clone().ok_or("Choose an asset file first")?;
                request(
                    "add_asset",
                    json!({"name": name, "category_id": f.category, "source_path": src,
                           "thumbnail_path": self.library_scratch_thumb(None)?, "tags": []}),
                )
                .map(|_| ())
            }
            M::CreateCategory => request("create_category", json!({"name": name})).map(|v| {
                let id = v["id"].as_str().unwrap_or("").to_string();
                // Back to the capture/import form with the new category chosen.
                if let Some(back) = f.return_to.as_ref() {
                    let mut back = (**back).clone();
                    back.category = id;
                    self.hud.chrome_state.library.form = Some(back);
                }
            }),
            M::RenameCategory => {
                let id = self
                    .hud
                    .chrome_state
                    .library
                    .category_id()
                    .unwrap_or("")
                    .to_string();
                request("rename_category", json!({"id": id, "name": name})).map(|_| ())
            }
            M::DeleteCategory => {
                let id = self
                    .hud
                    .chrome_state
                    .library
                    .category_id()
                    .unwrap_or("")
                    .to_string();
                request("delete_category", json!({"id": id})).map(|_| {
                    self.hud.chrome_state.library.category = None;
                })
            }
            M::RenameAsset => {
                request("rename_asset", json!({"id": f.asset_id, "name": name})).map(|_| ())
            }
            M::MoveAsset => request(
                "move_asset",
                json!({"id": f.asset_id, "category_id": f.category}),
            )
            .map(|_| ()),
            M::RemoveAsset => request("remove_asset", json!({"id": f.asset_id})).map(|_| ()),
        };
        self.library_clean_scratch();
        r?;
        let lib = &mut self.hud.chrome_state.library;
        let returned = f.mode == M::CreateCategory && f.return_to.is_some();
        if !returned {
            lib.form = None;
        }
        self.library_refresh();
        Ok(if matches!(f.mode, M::Capture | M::Import) {
            "Saved to your library".into()
        } else {
            "Library updated".into()
        })
    }

    /// Capture: the selected objects (exact geometry, the document's own export) go
    /// to the library under `name`; the current model is not saved or changed.
    fn library_capture(&mut self, name: &str, category: &str) -> Result<(), String> {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return Err("Select the objects to add first".into());
        }
        self.ensure_authority()?;
        let file = std::env::temp_dir().join(format!(
            "narwhal-library-capture-{}-{}.3dm",
            std::process::id(),
            self.generation
        ));
        let a = self.history.authority.as_ref().expect("set above");
        a.export(&ids, &file)?;
        let thumb = self.library_scratch_thumb(None)?;
        let r = request(
            "add_asset",
            json!({"name": name, "category_id": category,
                   "source_path": file.to_string_lossy(), "thumbnail_path": thumb, "tags": []}),
        );
        let _ = std::fs::remove_file(&file);
        r.map(|_| ())
    }

    /// A thumbnail file for the engine (OURS: grey when no preview is given).
    fn library_scratch_thumb(&self, png: Option<Vec<u8>>) -> Result<String, String> {
        let scratch = std::env::temp_dir().join(format!(
            "narwhal-library-thumb-{}-{}.png",
            std::process::id(),
            self.generation
        ));
        std::fs::write(&scratch, png.unwrap_or_else(grey_thumbnail)).map_err(|e| e.to_string())?;
        Ok(scratch.to_string_lossy().into_owned())
    }

    fn library_clean_scratch(&self) {
        let _ = std::fs::remove_file(std::env::temp_dir().join(format!(
            "narwhal-library-thumb-{}-{}.png",
            std::process::id(),
            self.generation
        )));
    }

    /// The file chooser (the installed one in tests, else the desktop's) over `filters`,
    /// starting in the document's folder (filedialog.start_dir).
    fn library_choose(
        &mut self,
        title: &str,
        open: bool,
        filters: &[(&str, &[&str])],
    ) -> Option<std::path::PathBuf> {
        let req = super::file_dialogs::FileRequest {
            title: title.to_string(),
            open,
            filters: filters
                .iter()
                .map(|(n, e)| (n.to_string(), e.iter().map(|x| x.to_string()).collect()))
                .collect(),
            start_dir: super::file_dialogs::start_dir(self.doc_file().as_deref()),
            file_name: None,
        };
        self.choose(req)
    }

    /// "Import asset file…": the file chooser, then the import form named after it.
    fn library_choose_asset_file(&mut self) -> Result<String, String> {
        if !self.dialogs {
            return Err("Import asset file: no file dialog in this session".into());
        }
        let Some(path) = self.library_choose("Import asset file", true, LIBRARY_ASSET_FILTERS)
        else {
            return Ok(String::new());
        };
        self.library_import_form(&path.to_string_lossy());
        Ok(String::new())
    }

    /// Opens the import form for `source` (the chooser's pick).
    pub(super) fn library_import_form(&mut self, source: &str) {
        use narwhal_host_chrome::panels::library::FormMode;
        self.hud
            .chrome_state
            .library
            .open_form(FormMode::Import, None, Some(source));
    }

    /// "Refresh preview" (OURS: the engine re-stores the grey placeholder; previews of
    /// asset files are not rendered natively yet -- said in the status line).
    fn library_refresh_preview(&mut self, id: &str) -> Result<String, String> {
        let thumb = self.library_scratch_thumb(None)?;
        let r = request(
            "refresh_thumbnail",
            json!({"id": id, "thumbnail_path": thumb}),
        );
        self.library_clean_scratch();
        r?;
        self.library_refresh();
        Ok("Preview refreshed (placeholder: asset previews are not rendered natively yet)".into())
    }

    /// The package chooser (Python `_package`): `.narwhallib` files.
    fn library_package_ask(&mut self, export: bool, replace: bool, current: bool) -> Changed {
        if !self.dialogs {
            self.hud.chrome_state.library.status =
                "Library packages: no file dialog in this session".into();
            return redraw();
        }
        let Some(path) = self.library_choose("Library package", !export, LIBRARY_PACKAGE_FILTERS)
        else {
            return redraw();
        };
        if export {
            let msg = self.library_export_package(&path, current);
            self.hud.chrome_state.library.status = match msg {
                Ok(m) | Err(m) => m,
            };
            return redraw();
        }
        if replace {
            return self.library_ask_replace(path);
        }
        self.library_import_package(&path, false)
    }

    /// Replace asks first (Python `import_package`).
    pub(super) fn library_ask_replace(&mut self, path: PathBuf) -> Changed {
        self.open_dialog(
            narwhal_host_chrome::Dialog::question_labelled(
                "Replace Library?",
                "Replace your Library catalogue? Existing model copies are unaffected. Export a backup first.",
                ["Cancel", "Don't Replace", "Replace"],
            ),
            super::dialogs::Purpose::LibraryReplace(path),
        );
        redraw()
    }

    /// Export to `path` (`.narwhallib` added when missing), all or the current category.
    pub(super) fn library_export_package(
        &mut self,
        path: &std::path::Path,
        current: bool,
    ) -> Result<String, String> {
        let mut path = path.to_path_buf();
        if !path
            .to_string_lossy()
            .to_lowercase()
            .ends_with(".narwhallib")
        {
            let mut s = path.into_os_string();
            s.push(".narwhallib");
            path = PathBuf::from(s);
        }
        let cat = if current {
            self.hud
                .chrome_state
                .library
                .category_id()
                .map(str::to_owned)
        } else {
            None
        };
        request(
            "export_library",
            json!({"path": path.to_string_lossy(), "category_id": cat}),
        )
        .map(|_| "Library exported".into())
    }

    /// Merge (or replace) the catalogue from a package.
    pub(super) fn library_import_package(
        &mut self,
        path: &std::path::Path,
        replace: bool,
    ) -> Changed {
        let r = request(
            "import_library",
            json!({"path": path.to_string_lossy(), "mode": if replace { "replace" } else { "merge" }}),
        );
        self.library_refresh();
        self.hud.chrome_state.library.status = match r {
            Ok(_) => "Library imported".into(),
            Err(e) => e,
        };
        redraw()
    }

    /// The pointer was released while a tile was pressed (None: no tile was).
    /// Python `insert_drop`: the cplane point under the pointer, moved to an object
    /// snap there when one is found, placed on that view's construction plane.
    pub(super) fn library_release(&mut self, x: f64, y: f64) -> Option<Changed> {
        let id = self.library_drag.take()?;
        self.library_ui.press = None;
        self.hud.chrome_state.library.ghost = None;
        let at = self.scene.view_at(x, y).and_then(|k| {
            let cam = &self.scene.views[k].camera;
            let (o, d) = cam.ray(x, y);
            let [origin, _, _, z] = cam.cplane;
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let den = dot(d, z);
            let hit = (den.abs() > 1e-12).then(|| {
                let t = dot([origin[0] - o[0], origin[1] - o[1], origin[2] - o[2]], z) / den;
                [o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t]
            })?;
            let point = self.snapped(x, y).map_or(hit, |s| s.point);
            Some((point, cam.cplane))
        });
        let over_tile = self
            .hud
            .chrome
            .as_ref()
            .and_then(|c| {
                let h = self.height as f64;
                c.frame().hit(x, h - y).cloned()
            })
            .is_some_and(|t| t == narwhal_host_chrome::Target::LibraryAsset(id.clone()));
        if at.is_none() && !over_tile {
            self.hud.chrome_state.library.status.clear();
            return Some(redraw());
        }
        Some(self.library_place(&id, at))
    }

    pub(super) fn library_place(
        &mut self,
        id: &str,
        at: Option<([f64; 3], [[f64; 3]; 4])>,
    ) -> Changed {
        let msg = self.library_insert(id, at);
        self.hud.chrome_state.library.status = match &msg {
            Ok(m) | Err(m) => m.clone(),
        };
        Changed {
            redraw: true,
            geometry: false,
            upload: true,
        }
    }

    /// P-E6 pointer motion: the hovered tile's tooltip timer (Python ui_core
    /// library_panel: any move restarts the 0.55 s delay) and the drag ghost once a
    /// pressed tile moved past the 6 px threshold. Window pixels, y down.
    pub(super) fn library_pointer(&mut self, x: f64, y: f64) {
        use narwhal_ui_core::library_panel::DRAG_THRESHOLD_PX;
        let h = self.height as f64;
        let lib = &mut self.hud.chrome_state.library;
        if let (Some(id), Some((sx, sy))) = (&self.library_drag, self.library_ui.press) {
            if self.library_ui.moved || (x - sx).hypot(y - sy) > DRAG_THRESHOLD_PX {
                self.library_ui.moved = true;
                lib.ghost = Some((id.clone(), [x, h - y]));
                lib.tooltip = None;
                self.library_ui.hover = None;
                return;
            }
        }
        let over = if self.hud.chrome_state.dock_tab == narwhal_host_chrome::DockTab::Library {
            self.hud
                .chrome
                .as_ref()
                .and_then(|c| match c.frame().hit(x, h - y) {
                    Some(
                        narwhal_host_chrome::Target::LibraryAsset(id)
                        | narwhal_host_chrome::Target::LibraryAssetMore(id),
                    ) => Some(id.clone()),
                    _ => None,
                })
        } else {
            None
        };
        let lib = &mut self.hud.chrome_state.library;
        lib.tooltip = None;
        self.library_ui.hover = over.map(|id| (id, [x, h - y], std::time::Instant::now()));
    }

    /// The hover tooltip shows once the pointer has rested `HOVER_TOOLTIP_DELAY_S` on a
    /// tile (and no drag, form or dropdown is up). Redraws when it just appeared.
    pub fn library_tick(&mut self, now: std::time::Instant) -> Changed {
        // A Library panel that is open at startup (restored from preferences or a
        // workspace) never saw a tab click: read its catalog once, here, and redraw.
        let st = &self.hud.chrome_state;
        let first = !self.library_loaded
            && st.dock_open
            && st.dock_tab == narwhal_host_chrome::DockTab::Library;
        if first {
            self.library_refresh();
        }
        let fade = self.library_fade(now);
        let tip = self.library_tooltip_tick(now);
        Changed {
            redraw: first || fade.redraw || tip.redraw,
            ..Default::default()
        }
    }

    /// The tile the hover fade climbs toward (ui_core `hover_tick` target): the
    /// hovered tile while no form, drag or dropdown is up.
    fn library_fade_target(&self) -> Option<String> {
        let st = &self.hud.chrome_state;
        let ok = st.library.form.is_none()
            && self.library_drag.is_none()
            && !st.dropdown_open
            && st.dock_tab == narwhal_host_chrome::DockTab::Library;
        self.library_ui
            .hover
            .as_ref()
            .filter(|_| ok)
            .map(|(id, _, _)| id.clone())
    }

    /// The hover fade wants the next tick within 1/60 s.
    pub fn library_animating(&self) -> bool {
        let target = self.library_fade_target();
        self.hud
            .chrome_state
            .library
            .hover_animating(target.as_deref())
    }

    /// Steps the hover fade one frame per `HOVER_TICK_INTERVAL_S` (ui_core
    /// `hover_tick`; Python `_hover_tick` at 1/60 s).
    fn library_fade(&mut self, now: std::time::Instant) -> Changed {
        use narwhal_ui_core::library_panel::HOVER_TICK_INTERVAL_S;
        let target = self.library_fade_target();
        let lib = &mut self.hud.chrome_state.library;
        if !lib.hover_animating(target.as_deref()) {
            self.library_ui.fade_step = None;
            return Changed::default();
        }
        let due = self
            .library_ui
            .fade_step
            .is_none_or(|t| now.duration_since(t).as_secs_f64() >= HOVER_TICK_INTERVAL_S * 0.9);
        if !due {
            return Changed::default();
        }
        self.library_ui.fade_step = Some(now);
        if lib.hover_step(target.as_deref()) {
            redraw()
        } else {
            Changed::default()
        }
    }

    fn library_tooltip_tick(&mut self, now: std::time::Instant) -> Changed {
        use narwhal_ui_core::library_panel::HOVER_TOOLTIP_DELAY_S;
        let st = &mut self.hud.chrome_state;
        let Some((id, at, since)) = &self.library_ui.hover else {
            return Changed::default();
        };
        let ready = now.duration_since(*since).as_secs_f64() >= HOVER_TOOLTIP_DELAY_S
            && self.library_drag.is_none()
            && st.library.form.is_none()
            && !st.dropdown_open
            && st.dock_tab == narwhal_host_chrome::DockTab::Library;
        if !ready || st.library.tooltip.is_some() {
            return Changed::default();
        }
        st.library.tooltip = Some((id.clone(), *at));
        redraw()
    }

    /// The Library-tab search box's and form name's keys (None: neither has the
    /// focus). Caret keys, Shift-selection, Ctrl+A/C/X/V edit mid-text.
    pub(super) fn library_key(
        &mut self,
        key: narwhal_ui_core::routing::Key,
        mods: u32,
        text: &str,
    ) -> Option<Changed> {
        if self.hud.chrome_state.dock_tab != narwhal_host_chrome::DockTab::Library {
            return None;
        }
        let lib = &mut self.hud.chrome_state.library;
        let form_focus = lib.form.as_ref().is_some_and(|f| f.focused);
        if !form_focus && !lib.search_focused {
            return None;
        }
        use narwhal_ui_core::routing::Key;
        match key {
            Key::Ret | Key::NumpadEnter if form_focus => {
                let r = self.library_submit();
                self.hud.chrome_state.library.status = match r {
                    Ok(m) | Err(m) => m,
                };
                return Some(redraw());
            }
            Key::Esc if form_focus => {
                self.hud.chrome_state.library.close_form();
                return Some(redraw());
            }
            Key::Ret | Key::NumpadEnter | Key::Esc => {
                lib.search_focused = false;
                return Some(redraw());
            }
            _ => {}
        }
        let k = match super::report::text_key(key, mods, text, &mut *self.clipboard) {
            Some(k) => k,
            None => return Some(Changed::default()),
        };
        let (changed, copied) = self.hud.chrome_state.library.search_text_key(k)?;
        if let Some(c) = copied.filter(|c| !c.is_empty()) {
            self.clipboard.set(c);
        }
        if changed {
            self.library_refresh();
        }
        Some(redraw())
    }

    /// Registers each listed asset's thumbnail once (painter ids from THUMB_ID_BASE).
    fn library_thumbnails(&mut self) {
        let assets = std::mem::take(&mut self.hud.chrome_state.library.assets);
        let mut out = Vec::with_capacity(assets.len());
        for mut a in assets {
            let next = crate::ui::THUMB_ID_BASE + self.library_thumbs.len() as u32;
            a.image = match self.library_thumbs.get(&a.thumbnail) {
                Some(id) if self.hud.failed_images.contains(id) => None,
                Some(id) => Some(*id),
                None if next < narwhal_ui_core::draw_list::MAX_IMAGE_ID => {
                    match narwhal_ui_paint_wgpu::RgbaImage::load_png(std::path::Path::new(
                        &a.thumbnail,
                    )) {
                        Ok(img) => {
                            self.hud
                                .pending_images
                                .push((next, img.width, img.height, img.pixels));
                            self.library_thumbs.insert(a.thumbnail.clone(), next);
                            Some(next)
                        }
                        Err(_) => None,
                    }
                }
                None => None,
            };
            out.push(a);
        }
        self.hud.chrome_state.library.assets = out;
    }

    /// Python `insert(asset, point, plane)`: placed on `at`'s construction plane at its
    /// point, or (a click) on the active view's construction plane at its origin.
    ///
    /// In a live session (`async_open`) the read, exact placement bounds, transform and
    /// fresh OCCT measure run on a WORKER (MEASURED kk: 470 ms that froze the window, so
    /// the next orbit's first ~20 moves never drew); the UI thread only commits the placed
    /// objects as ONE Undo step when it is ready ([`App::library_jobs_poll`]). A file the
    /// worker refuses to prepare (blocks, STEP) inserts synchronously, as before.
    fn library_insert(
        &mut self,
        id: &str,
        at: Option<([f64; 3], [[f64; 3]; 4])>,
    ) -> Result<String, String> {
        let asset = self
            .hud
            .chrome_state
            .library
            .assets
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .ok_or("Library: that asset is no longer listed")?;
        if self.runner.active_name().is_some() {
            return Err("Finish the current command before inserting an asset".into());
        }
        let (point, plane) = match at {
            Some((p, plane)) => (Some(p), plane),
            None => (None, self.scene.camera().cplane),
        };
        self.ensure_authority()?;
        let path = PathBuf::from(&asset.source_file);
        if self.async_open {
            let target = self
                .history
                .authority
                .as_ref()
                .expect("set above")
                .placement_target();
            let (send, result) = std::sync::mpsc::channel();
            let worker_path = path.clone();
            let upp = self.scene.exact_target_units_per_pixel();
            std::thread::Builder::new()
                .name("library-insert".into())
                .spawn(move || {
                    let r = crate::authority::Authority::prepare_placed(
                        &worker_path,
                        target,
                        point,
                        plane,
                    )
                    .map(|prepared| {
                        let display = crate::authority::display_cache(prepared.document())
                            .map(|doc| crate::exact::Prepared::build(&doc, upp))
                            .unwrap_or_default();
                        (prepared, display)
                    });
                    let _ = send.send(r);
                })
                .map_err(|e| format!("Library: could not start the insert: {e}"))?;
            self.library_jobs.push_back(LibraryJob {
                name: asset.name.clone(),
                path,
                point,
                plane,
                generation: self.generation,
                result,
            });
            return Ok(format!("Inserting {}...", asset.name));
        }
        self.library_insert_now(&asset.name, &path, point, plane)
    }

    /// The synchronous insert: read, place and commit on this thread.
    fn library_insert_now(
        &mut self,
        name: &str,
        path: &std::path::Path,
        point: Option<[f64; 3]>,
        plane: [[f64; 3]; 4],
    ) -> Result<String, String> {
        self.ensure_authority()?;
        let a = self.history.authority.as_mut().expect("set above");
        let n = a.import_placed(path, point, plane)?;
        self.library_inserted(name, n)
    }

    fn library_inserted(&mut self, name: &str, n: usize) -> Result<String, String> {
        self.history.refresh_all(&mut self.scene.doc)?;
        self.scene.selected.clear();
        self.scene.rebuild();
        self.sync();
        Ok(format!("Inserted {name} ({n} objects)"))
    }

    /// A Library insert is still being placed on its worker.
    pub fn library_inserting(&self) -> bool {
        !self.library_jobs.is_empty()
    }

    /// The event loop's turn for Library inserts: commits, in drop order, every job whose
    /// worker finished, never waiting for one. A job waits while a command runs; one the
    /// worker refused to prepare inserts synchronously.
    pub fn library_jobs_poll(&mut self) -> Changed {
        if self.closed {
            return Changed::default();
        }
        let mut changed = false;
        while let Some(job) = self.library_jobs.front() {
            if self.runner.active_name().is_some() {
                break;
            }
            let r = match job.result.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Ok(r) => r,
                Err(_) => Err("Library: the insert stopped".into()),
            };
            let job = self.library_jobs.pop_front().expect("front above");
            let msg = match r {
                _ if job.generation != self.generation => Err(format!(
                    "Library: {} was not inserted (the document was replaced)",
                    job.name
                )),
                Ok((prepared, display)) => self
                    .ensure_authority()
                    .and_then(|_| {
                        let a = self.history.authority.as_mut().expect("set above");
                        a.insert_prepared(prepared)
                    })
                    .and_then(|n| {
                        self.scene.exact.prefill(display);
                        self.library_inserted(&job.name, n)
                    })
                    .or_else(|e| {
                        // units changed meanwhile: place it again here, exactly as before
                        if e.starts_with("refused: the document units changed") {
                            self.library_insert_now(&job.name, &job.path, job.point, job.plane)
                        } else {
                            Err(e)
                        }
                    }),
                Err(e) if e.starts_with("not prepared") => {
                    self.library_insert_now(&job.name, &job.path, job.point, job.plane)
                }
                Err(e) => Err(e),
            };
            self.hud.chrome_state.library.status = match &msg {
                Ok(m) | Err(m) => m.clone(),
            };
            changed = true;
        }
        Changed {
            redraw: changed,
            geometry: false,
            upload: changed,
        }
    }

    fn library_add_current(&mut self) -> Result<String, String> {
        let a = self
            .history
            .authority
            .as_ref()
            .ok_or("Save the document first: the library stores files")?;
        let path = a
            .doc
            .path()
            .map(|p| p.to_path_buf())
            .ok_or("Save the document first: the library stores files")?;
        if a.doc.is_modified() {
            return Err("Save the document first: the library stores the saved file".into());
        }
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Untitled".into());
        let thumb = a
            .doc
            .opened_preview()
            .ok()
            .flatten()
            .and_then(|(w, h, px)| crate::document::encode_png(w, h, &px).ok())
            .unwrap_or_else(grey_thumbnail);
        let scratch = std::env::temp_dir().join(format!(
            "narwhal-library-thumb-{}-{}.png",
            std::process::id(),
            self.generation
        ));
        std::fs::write(&scratch, &thumb).map_err(|e| e.to_string())?;
        let category = self
            .hud
            .chrome_state
            .library
            .category_id()
            .unwrap_or("uncategorized")
            .to_string();
        let r = request(
            "add_asset",
            json!({
                "name": name,
                "category_id": category,
                "source_path": path.to_string_lossy(),
                "thumbnail_path": scratch.to_string_lossy(),
                "tags": [],
            }),
        );
        let _ = std::fs::remove_file(&scratch);
        r.map(|_| format!("Added {name} to the library"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::typed;
    use super::*;
    use crate::document::Document;
    use crate::render::Mode;
    use crate::Scene;
    use narwhal_host_chrome::{DockTab, Target};

    #[test]
    fn library_folder_is_per_user_on_each_platform() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| std::ffi::OsString::from(v))
            }
        };
        let win = PathBuf::from(r"C:\Users\u\AppData\Local");
        // Windows: no HOME there; the per-user local data folder.
        assert_eq!(
            library_root_in(true, env(&[("LOCALAPPDATA", r"C:\Users\u\AppData\Local")])),
            win.join("Narwhal3D").join("library")
        );
        assert_eq!(
            library_root_in(true, env(&[("USERPROFILE", r"C:\Users\u"), ("HOME", "/x")])),
            PathBuf::from(r"C:\Users\u")
                .join("AppData")
                .join("Local")
                .join("Narwhal3D")
                .join("library")
        );
        // Linux: XDG (absolute only), else HOME.
        assert_eq!(
            library_root_in(false, env(&[("HOME", "/h"), ("XDG_DATA_HOME", "rel")])),
            PathBuf::from("/h/.local/share/Narwhal3D/library")
        );
        assert_eq!(
            library_root_in(false, env(&[("HOME", "/h"), ("XDG_DATA_HOME", "/d")])),
            PathBuf::from("/d/Narwhal3D/library")
        );
        // The override wins everywhere.
        assert_eq!(
            library_root_in(
                true,
                env(&[("NARWHAL_LIBRARY_ROOT", "/r"), ("LOCALAPPDATA", "/l")])
            ),
            PathBuf::from("/r")
        );
    }

    fn mono(t: &str, _: f64) -> f64 {
        t.chars().count() as f64 * 7.0
    }

    /// The engine, built from native/library_core when it is not there yet.
    /// The tests share NARWHAL_LIBRARY_ROOT (process-wide): one at a time.
    static LIB_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn built_engine() -> PathBuf {
        if let Some(p) = engine() {
            return p;
        }
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../library_core");
        let ok = std::process::Command::new(cargo)
            .args(["build", "--release", "--offline", "-j", "4"])
            .current_dir(&dir)
            .env_remove("CARGO_TARGET_DIR")
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "native/library_core must build for the Library tests");
        engine().expect("the engine after building it")
    }

    /// Add current file stores the saved document; its tile inserts it as one Undo
    /// step; the filter cycles through the engine's categories.
    #[test]
    fn the_library_adds_and_inserts_through_the_engine() {
        let _lock = LIB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        built_engine();
        let dir = std::env::temp_dir().join(format!("nw-host-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NARWHAL_LIBRARY_ROOT", dir.join("library"));
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.chrome_state.dock_tab = DockTab::Library;
        let press = |a: &mut App, t: Target| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let q = a
                .hud
                .chrome
                .as_ref()
                .unwrap()
                .frame()
                .rect_of(&t)
                .unwrap_or_else(|| panic!("{t:?} drawn"));
            let (x, y) = ((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
            a.click(x, y);
        };
        // Unsaved: refused by name.
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        press(&mut a, Target::LibraryAdd);
        press(&mut a, Target::DropdownItem(2)); // "+" menu: Add current file
        assert!(
            a.hud
                .chrome_state
                .library
                .status
                .starts_with("Save the document first"),
            "{}",
            a.hud.chrome_state.library.status
        );
        // Saved as a project: today's app keeps a .3dm Save as an interchange copy, so
        // the document itself has a file only after a .narwhal Save.
        let file = dir.join("bracket.narwhal");
        typed(&mut a, &format!("Save {}\n", file.display()));
        // Changed since the save: the library would store older content -- refused.
        typed(&mut a, "Line\n0,5,0\n10,5,0\n");
        press(&mut a, Target::LibraryAdd);
        press(&mut a, Target::DropdownItem(2)); // "+" menu: Add current file
        assert!(
            a.hud.chrome_state.library.status.contains("saved file"),
            "{}",
            a.hud.chrome_state.library.status
        );
        typed(&mut a, "Undo\n");
        assert!(!a.is_dirty());
        press(&mut a, Target::LibraryAdd);
        press(&mut a, Target::DropdownItem(2)); // "+" menu: Add current file
        assert_eq!(
            a.hud.chrome_state.library.status,
            "Added bracket to the library"
        );
        let p = &a.hud.chrome_state.library;
        assert_eq!(p.assets.len(), 1);
        assert!(p.categories.iter().any(|(id, _)| id == "uncategorized"));
        let id = p.assets[0].id.clone();
        assert_eq!(p.assets[0].category_id, "uncategorized");
        // Insert: one more line, ONE Undo step.
        let undos = |a: &App| a.history.authority.as_ref().unwrap().doc.undo_count();
        let n = undos(&a);
        press(&mut a, Target::LibraryAsset(id));
        assert_eq!(
            a.scene.doc.objects.len(),
            2,
            "{}",
            a.hud.chrome_state.library.status
        );
        assert_eq!(undos(&a), n + 1);
        assert!(a
            .hud
            .chrome_state
            .library
            .status
            .starts_with("Inserted bracket"));
        // Its stored thumbnail is registered with the painter and drawn on the tile.
        let p = &a.hud.chrome_state.library;
        let img = p.assets[0].image.expect("a thumbnail image id");
        assert!(img >= crate::ui::THUMB_ID_BASE);
        assert!(a
            .hud
            .pending_images
            .iter()
            .any(|(i, w, h, px)| *i == img && px.len() == (*w * *h * 4) as usize));
        // P-E6 hover: resting on a tile shows its tooltip after the delay; a move restarts it.
        let id = p.assets[0].id.clone();
        a.hud.encode(w, h, &mut mono).unwrap();
        let q = a
            .hud
            .chrome
            .as_ref()
            .unwrap()
            .frame()
            .rect_of(&Target::LibraryAsset(id.clone()))
            .unwrap();
        let (tx, ty) = ((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
        a.cursor(tx, ty);
        let t0 = std::time::Instant::now();
        a.library_tick(t0);
        assert!(
            a.hud.chrome_state.library.tooltip.is_none(),
            "not before the delay"
        );
        a.library_tick(t0 + std::time::Duration::from_millis(600));
        assert_eq!(
            a.hud
                .chrome_state
                .library
                .tooltip
                .as_ref()
                .map(|t| t.0.as_str()),
            Some(id.as_str())
        );
        a.cursor(tx + 1.0, ty);
        assert!(
            a.hud.chrome_state.library.tooltip.is_none(),
            "a move hides it"
        );
        // Drag-to-place: pressed on the tile, moved (the ghost follows), released over
        // the view -- Python insert_drop: the asset's bottom-centre lands on the
        // construction plane under the pointer.
        a.press_with(tx, ty, false, false);
        a.cursor(tx + 3.0, ty);
        assert!(
            a.hud.chrome_state.library.ghost.is_none(),
            "inside the drag threshold"
        );
        let k = a.scene.active;
        let cam = a.scene.views[k].camera;
        let (vx, vy) = (cam.x0 + cam.width * 0.3, cam.y0 + cam.height * 0.6);
        a.cursor(vx, vy);
        let g = a
            .hud
            .chrome_state
            .library
            .ghost
            .clone()
            .expect("the drag ghost");
        assert_eq!((g.0.as_str(), g.1), (id.as_str(), [vx, h as f64 - vy]));
        let (o, d) = cam.ray(vx, vy);
        let [origin, _, _, z] = cam.cplane;
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let t = dot([origin[0] - o[0], origin[1] - o[1], origin[2] - o[2]], z) / dot(d, z);
        let drop = [o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t];
        let n = undos(&a);
        a.release(vx, vy);
        assert!(
            a.hud.chrome_state.library.ghost.is_none(),
            "the ghost ends on release"
        );
        assert_eq!(undos(&a), n + 1, "one Undo step");
        assert_eq!(a.scene.doc.objects.len(), 3);
        let near = |got: [f64; 3], want: [f64; 3]| (0..3).all(|i| (got[i] - want[i]).abs() < 1e-6);
        let (lo, hi) = crate::geom::bounds(&a.scene.doc.objects[2].geometry).unwrap();
        // The stored line ran (0,0,0)-(10,0,0): its bottom-centre (5,0,0) is at the drop.
        assert!(
            near(lo, [drop[0] - 5.0, drop[1], drop[2]])
                && near(hi, [drop[0] + 5.0, drop[1], drop[2]]),
            "{lo:?} {hi:?} vs {drop:?}"
        );
        // A drop next to an object snap lands ON it (Python snap_at), on a ROTATED
        // construction plane: the line follows the plane's x axis (world Y here).
        let end = [drop[0] + 5.0, drop[1], drop[2]];
        if !a.hud.flag("osnap") {
            a.hud.toggle("osnap");
        }
        let plane = [
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        a.scene.views[k].camera.cplane = plane;
        let cam = a.scene.views[k].camera;
        let (ex, ey) = crate::snap::project(&cam, end).unwrap();
        a.hud.encode(w, h, &mut mono).unwrap();
        a.press_with(tx, ty, false, false);
        a.cursor(ex + 2.0, ey + 1.0);
        let n = undos(&a);
        a.release(ex + 2.0, ey + 1.0);
        assert_eq!(undos(&a), n + 1, "{}", a.hud.chrome_state.library.status);
        let (lo, hi) = crate::geom::bounds(&a.scene.doc.objects[3].geometry).unwrap();
        assert!(
            near(lo, [end[0], end[1] - 5.0, end[2]]) && near(hi, [end[0], end[1] + 5.0, end[2]]),
            "snapped to the end, along world Y: {lo:?} {hi:?} vs {end:?}"
        );
        // Search: the engine's query filters the tiles.
        press(&mut a, Target::LibrarySearch);
        for c in "zz".chars() {
            a.key(narwhal_ui_core::routing::Key::A, 0, &c.to_string());
        }
        assert!(a.hud.chrome_state.library.assets.is_empty(), "no match");
        a.key(narwhal_ui_core::routing::Key::BackSpace, 0, "");
        a.key(narwhal_ui_core::routing::Key::BackSpace, 0, "");
        for c in "BRACK".chars() {
            a.key(narwhal_ui_core::routing::Key::A, 0, &c.to_string());
        }
        assert_eq!(
            a.hud.chrome_state.library.assets.len(),
            1,
            "case-blind name match"
        );
        // The filter: the category list drops down (All, then each category).
        press(&mut a, Target::LibraryCategory);
        press(&mut a, Target::DropdownItem(1));
        assert_eq!(
            a.hud.chrome_state.library.category_id(),
            Some(a.hud.chrome_state.library.categories[0].0.as_str())
        );
        std::env::remove_var("NARWHAL_LIBRARY_ROOT");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// User bug: a Library panel that is already open when the app starts (restored
    /// from preferences) showed no images until Library was clicked again. The first
    /// tick reads the catalog, queues each thumbnail and asks for one redraw; the
    /// next paint registers and draws it; later ticks stay idle (no redraw loop).
    #[test]
    fn a_library_panel_open_at_startup_loads_its_images_without_a_click() {
        let _lock = LIB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        built_engine();
        let dir = std::env::temp_dir().join(format!("nw-host-libfirst-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NARWHAL_LIBRARY_ROOT", dir.join("library"));
        // A library holding one asset with a magenta thumbnail.
        let src = dir.join("part.3dm");
        std::fs::write(&src, b"").unwrap();
        let thumb = dir.join("thumb.png");
        let mut png = Vec::new();
        {
            let mut e = png::Encoder::new(&mut png, 8, 8);
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Eight);
            let mut w = e.write_header().unwrap();
            w.write_image_data(&[255u8, 0, 255, 255].repeat(64))
                .unwrap();
        }
        std::fs::write(&thumb, &png).unwrap();
        request(
            "add_asset",
            json!({"name": "Part", "category_id": "uncategorized",
                   "source_path": src.to_string_lossy(),
                   "thumbnail_path": thumb.to_string_lossy(), "tags": []}),
        )
        .expect("asset added");
        // Startup with the Library restored as the open panel (no SetDockTab).
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.hud.chrome_state.dock_tab = DockTab::Library;
        a.set_dock_open(true);
        a.resize(w, h);
        assert!(a.hud.chrome_state.library.assets.is_empty());
        let now = std::time::Instant::now();
        assert!(a.library_tick(now).redraw, "the first tick redraws");
        let p = &a.hud.chrome_state.library;
        assert_eq!(p.assets.len(), 1, "{}", p.status);
        assert!(p.assets[0].image.is_some(), "thumbnail queued");
        assert_eq!(a.hud.pending_images.len(), 1);
        assert!(!a.library_tick(now).redraw, "read once: no redraw loop");
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let t = crate::render::Offscreen::new(&gpu, w, h);
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, w, h).unwrap();
        let magenta = t
            .read(&gpu)
            .chunks_exact(4)
            .filter(|p| p[0] > 240 && p[1] < 15 && p[2] > 240)
            .count();
        assert!(
            magenta > 400,
            "thumbnail pixels on the first paint: {magenta}"
        );
        std::env::remove_var("NARWHAL_LIBRARY_ROOT");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A queued thumbnail is registered with the painter before the paint that draws
    /// it: the tile shows its pixels.
    #[test]
    fn a_thumbnail_paints_on_its_tile() {
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.chrome_state.dock_tab = DockTab::Library;
        let id = crate::ui::THUMB_ID_BASE;
        a.hud.chrome_state.library.assets = vec![LibraryAsset {
            id: "a".into(),
            name: "Part".into(),
            image: Some(id),
            ..Default::default()
        }];
        a.hud
            .pending_images
            .push((id, 2, 2, [255u8, 0, 255, 255].repeat(4)));
        let gfx = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gfx, crate::render::UI_FORMAT).unwrap();
        let t = crate::render::Offscreen::new(&gfx, w, h);
        overlay.paint(&gfx, &mut a.hud, &t.ui_view, w, h).unwrap();
        let px = t.read(&gfx);
        let magenta = px
            .chunks_exact(4)
            .filter(|p| p[0] > 240 && p[1] < 15 && p[2] > 240)
            .count();
        assert!(magenta > 400, "thumbnail pixels: {magenta}");
        assert!(a.hud.pending_images.is_empty(), "registered once");
        // A thumbnail the painter refuses (bad size) falls back to a plain tile; the
        // frame still paints, now and on later frames.
        let bad = id + 1;
        a.hud.chrome_state.library.assets[0].image = Some(bad);
        a.hud.pending_images.push((bad, 2, 2, vec![0u8; 3]));
        overlay.paint(&gfx, &mut a.hud, &t.ui_view, w, h).unwrap();
        assert_eq!(a.hud.chrome_state.library.assets[0].image, None);
        assert!(a.hud.failed_images.contains(&bad));
        overlay.paint(&gfx, &mut a.hud, &t.ui_view, w, h).unwrap();
    }

    /// Curved NURBS assets use tight exact curve bounds for selection/base centre and
    /// thumbnail framing (Perspective camera), never the loose control-point hull.
    #[test]
    fn library_curve_bounds_and_thumbnail_framing_ignore_control_hull() {
        let wave = crate::document::NurbsCurve {
            order: 4,
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            cvs: vec![
                0.0, 0.0, 0.0, 1.0, //
                2.0, 0.0, 60.0, 1.0, //
                5.0, 0.0, -40.0, 1.0, //
                8.0, 0.0, 0.0, 1.0, //
            ],
            rational: false,
        };
        let s19 = 19.0_f64.sqrt();
        let eval_z = |t: f64| 180.0 * t - 480.0 * t * t + 300.0 * t * t * t;
        let want_zmin = eval_z((8.0 + s19) / 15.0);
        let want_zmax = eval_z((8.0 - s19) / 15.0);
        let want_center_z = 0.5 * (want_zmin + want_zmax);

        let doc = Document {
            objects: vec![crate::document::Object {
                id: [11; 16],
                color: [20, 80, 160, 255],
                geometry: crate::document::Geometry::Curve(wave),
            }],
            ..Default::default()
        };
        let (w, h) = (320u32, 240u32);
        let mut a = App::new(Scene::new(doc, w as f64, h as f64), Mode::Shaded, h);
        a.scene.selected.push(0);

        // Selection / base centre matches tight exact bounds, not control-hull centre (Z=10).
        let centre = a.selection_centre().expect("selection centre");
        assert!((centre[0] - 4.0).abs() < 1e-9, "{centre:?}");
        assert!(centre[1].abs() < 1e-9, "{centre:?}");
        assert!(
            (centre[2] - want_center_z).abs() < 1e-9,
            "got z={}, expected {want_center_z} (hull centre is 10.0)",
            centre[2]
        );
        assert!((10.0 - want_center_z).abs() > 0.9);

        // Thumbnail rendering uses the tight-framed Perspective camera, not the loose control hull.
        let persp = &a.scene.views[1].camera;
        assert!(
            (persp.target[2] - want_center_z).abs() < 1e-9,
            "thumbnail camera target z={}, expected {want_center_z}",
            persp.target[2]
        );
        let mut hull_cam = *persp;
        hull_cam.zoom_extents([0.0, 0.0, -40.0], [8.0, 0.0, 60.0]);
        assert!(
            persp.distance < hull_cam.distance * 0.5,
            "tight distance {} should be much smaller than hull {}",
            persp.distance,
            hull_cam.distance
        );
        let gfx = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let thumb = a.scene.thumbnail(&gfx, Mode::Shaded, 128, 128);
        assert_eq!(thumb.len(), 128 * 128 * 4);
    }

    /// P-E3/E4/E5: the header "+" / "..." and an asset's right-click open the Python
    /// app's Library menus; their forms mutate the real catalog through the engine;
    /// capture stores only the selected object without saving the model; packages
    /// export, merge and replace (Replace asks first).
    #[test]
    fn library_menus_forms_capture_and_packages() {
        use narwhal_host_chrome::panels::library::{FormMode, LibMenu};
        use narwhal_ui_core::routing::Key;
        let _lock = LIB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        built_engine();
        let dir = std::env::temp_dir().join(format!("nw-host-libm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NARWHAL_LIBRARY_ROOT", dir.join("library"));
        let (w, h) = (1280u32, 800u32);
        let mut a = App::new(Scene::new(Document::default(), 10.0, 10.0), Mode::Shaded, h);
        a.width = w;
        a.enable_chrome().unwrap();
        a.resize(w, h);
        a.hud.chrome_state.dock_tab = DockTab::Library;
        let at = |a: &mut App, t: &Target| {
            a.hud.encode(w, h, &mut mono).unwrap();
            let q = a.hud.chrome.as_ref().unwrap().frame().rect_of(t);
            q.map(|q| ((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0))
        };
        let press = |a: &mut App, t: Target| {
            let (x, y) = at(a, &t).unwrap_or_else(|| panic!("{t:?} drawn"));
            a.click(x, y);
        };
        let typ = |a: &mut App, s: &str| {
            for c in s.chars() {
                a.key(Key::A, 0, &c.to_string());
            }
        };
        let status = |a: &App| a.hud.chrome_state.library.status.clone();
        // Two objects, one selected, unsaved: capture stores only that one.
        typed(&mut a, "Line\n0,0,0\n10,0,0\n");
        typed(&mut a, "Line\n0,5,0\n4,5,0\n");
        a.scene.selected = vec![1];
        press(&mut a, Target::LibraryAdd);
        assert_eq!(a.hud.chrome_state.library.menu, Some(LibMenu::Add));
        press(&mut a, Target::DropdownItem(0)); // Add selected object…
        let f = a
            .hud
            .chrome_state
            .library
            .form
            .as_ref()
            .expect("capture form");
        assert_eq!(f.mode, FormMode::Capture);
        assert!(f.focused, "the name box takes the keyboard");
        // Cancel changes nothing.
        press(&mut a, Target::LibraryFormCancel);
        assert!(a.hud.chrome_state.library.form.is_none());
        press(&mut a, Target::LibraryAdd);
        press(&mut a, Target::DropdownItem(0));
        // Empty name refused, form kept.
        press(&mut a, Target::LibraryFormSubmit);
        assert_eq!(status(&a), "Enter a name first");
        assert!(a.hud.chrome_state.library.form.is_some());
        // "+" beside the category: New category, then back to the capture form with it.
        typ(&mut a, "Peg");
        press(&mut a, Target::LibraryFormNewCategory);
        assert_eq!(
            a.hud.chrome_state.library.form.as_ref().unwrap().mode,
            FormMode::CreateCategory
        );
        typ(&mut a, "Hardware");
        a.key(Key::Ret, 0, "");
        let f = a
            .hud
            .chrome_state
            .library
            .form
            .as_ref()
            .expect("back to capture");
        assert_eq!(f.mode, FormMode::Capture);
        assert_eq!(f.name.text(), "Peg", "the draft name survived");
        let hw = a
            .hud
            .chrome_state
            .library
            .categories
            .iter()
            .find(|(_, n)| n == "Hardware")
            .unwrap()
            .0
            .clone();
        assert_eq!(f.category, hw);
        // Mid-text edit: Home, then type -> "XPeg".
        a.key(Key::Home, 0, "");
        typ(&mut a, "X");
        assert_eq!(
            a.hud
                .chrome_state
                .library
                .form
                .as_ref()
                .unwrap()
                .name
                .text(),
            "XPeg"
        );
        press(&mut a, Target::LibraryFormSubmit);
        assert_eq!(status(&a), "Saved to your library");
        assert!(a.hud.chrome_state.library.form.is_none());
        assert!(a.is_dirty(), "the model was not saved or replaced");
        let asset = a.hud.chrome_state.library.assets[0].clone();
        assert_eq!(
            (asset.name.as_str(), asset.category_id.as_str()),
            ("XPeg", hw.as_str())
        );
        // Inserting it adds ONE line (only the selected object was captured).
        let n = a.scene.doc.objects.len();
        press(&mut a, Target::LibraryAsset(asset.id.clone()));
        assert_eq!(a.scene.doc.objects.len(), n + 1, "{}", status(&a));
        // Asset right-click: Rename, Move, Remove.
        let (x, y) = at(&mut a, &Target::LibraryAsset(asset.id.clone())).unwrap();
        a.nav_press(x, y, narwhal_host_chrome::PointerButton::Right);
        assert_eq!(
            a.hud.chrome_state.library.menu,
            Some(LibMenu::Asset(asset.id.clone()))
        );
        press(&mut a, Target::DropdownItem(1)); // Rename asset…
        let f = a.hud.chrome_state.library.form.as_ref().unwrap();
        assert_eq!(
            (f.mode, f.name.text().as_str()),
            (FormMode::RenameAsset, "XPeg")
        );
        a.key(Key::A, crate::camera::MOD_CTRL, "");
        typ(&mut a, "Dowel");
        a.key(Key::Ret, 0, "");
        assert_eq!(a.hud.chrome_state.library.assets[0].name, "Dowel");
        let (x, y) = at(&mut a, &Target::LibraryAsset(asset.id.clone())).unwrap();
        a.nav_press(x, y, narwhal_host_chrome::PointerButton::Right);
        press(&mut a, Target::DropdownItem(2)); // Move to category…
        press(&mut a, Target::LibraryFormCategory);
        let unc = a
            .hud
            .chrome_state
            .library
            .categories
            .iter()
            .position(|(id, _)| id == "uncategorized")
            .unwrap();
        press(&mut a, Target::DropdownItem(unc));
        press(&mut a, Target::LibraryFormSubmit);
        assert_eq!(
            a.hud.chrome_state.library.assets[0].category_id,
            "uncategorized"
        );
        // Packages: export all, remove the asset, merge it back.
        let pkg = dir.join("backup");
        assert_eq!(
            a.library_export_package(&pkg, false),
            Ok("Library exported".into())
        );
        assert!(dir.join("backup.narwhallib").is_file(), "extension added");
        let (x, y) = at(&mut a, &Target::LibraryAsset(asset.id.clone())).unwrap();
        a.nav_press(x, y, narwhal_host_chrome::PointerButton::Right);
        press(&mut a, Target::DropdownItem(4)); // Remove from Library…
        assert!(a
            .hud
            .chrome_state
            .library
            .form
            .as_ref()
            .unwrap()
            .mode
            .is_danger());
        press(&mut a, Target::LibraryFormSubmit);
        assert!(a.hud.chrome_state.library.assets.is_empty());
        a.library_import_package(&dir.join("backup.narwhallib"), false);
        assert_eq!(status(&a), "Library imported");
        assert_eq!(a.hud.chrome_state.library.assets.len(), 1);
        // Replace asks first; Cancel keeps the catalogue.
        a.library_ask_replace(dir.join("backup.narwhallib"));
        assert!(a.dialog_purpose.is_some(), "Replace asks first");
        // Category management from "...": rename then delete Hardware (assets kept).
        let k = a
            .hud
            .chrome_state
            .library
            .categories
            .iter()
            .position(|(id, _)| *id == hw)
            .unwrap();
        a.hud.chrome_state.library.category = Some(k);
        a.dialog_purpose = None;
        a.hud.dialog = None;
        press(&mut a, Target::LibraryManage);
        let rows = a.hud.chrome_state.library.menu_rows(&LibMenu::Manage);
        assert_eq!(rows.len(), 7, "rename/delete offered for a user category");
        press(&mut a, Target::DropdownItem(5)); // Rename category…
        a.key(Key::A, crate::camera::MOD_CTRL, "");
        typ(&mut a, "Fixings");
        a.key(Key::Ret, 0, "");
        assert!(a
            .hud
            .chrome_state
            .library
            .categories
            .iter()
            .any(|(_, n)| n == "Fixings"));
        press(&mut a, Target::LibraryManage);
        press(&mut a, Target::DropdownItem(6)); // Delete category…
        press(&mut a, Target::LibraryFormSubmit);
        assert!(!a
            .hud
            .chrome_state
            .library
            .categories
            .iter()
            .any(|(id, _)| *id == hw));
        assert_eq!(a.hud.chrome_state.library.category, None);
        std::env::remove_var("NARWHAL_LIBRARY_ROOT");
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// P-E6 pointer state between a tile press and its release, and the hovered tile.
#[derive(Clone, Debug, Default)]
pub(crate) struct LibUi {
    /// Window pixel where the tile was pressed.
    pub press: Option<(f64, f64)>,
    /// The press has moved past the drag threshold (the ghost follows the pointer).
    pub moved: bool,
    /// The hovered tile, the pointer (chrome coordinates, y up) and when it last moved.
    pub hover: Option<(String, [f64; 2], std::time::Instant)>,
    /// When the hover fade last stepped (one frame per `HOVER_TICK_INTERVAL_S`).
    pub fade_step: Option<std::time::Instant>,
}

#[cfg(all(test, feature = "exact"))]
#[path = "library_insert_tests.rs"]
mod insert_tests;
