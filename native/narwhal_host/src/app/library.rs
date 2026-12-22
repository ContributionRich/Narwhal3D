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
                self.hud.chrome_state.library.status =
                    "Release over a view to place it there".into();
                Some(redraw())
            }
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

    /// The pointer was released while a tile was pressed (None: no tile was).
    pub(super) fn library_release(&mut self, x: f64, y: f64) -> Option<Changed> {
        let id = self.library_drag.take()?;
        let at = self.scene.view_at(x, y).and_then(|k| {
            let cam = &self.scene.views[k].camera;
            let (o, d) = cam.ray(x, y);
            let [origin, _, _, z] = cam.cplane;
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let den = dot(d, z);
            (den.abs() > 1e-12).then(|| {
                let t = dot([origin[0] - o[0], origin[1] - o[1], origin[2] - o[2]], z) / den;
                [o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t]
            })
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

    fn library_place(&mut self, id: &str, at: Option<[f64; 3]>) -> Changed {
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

    /// The Library-tab search box's keys (None: it does not have the focus).
    pub(super) fn library_key(
        &mut self,
        key: narwhal_ui_core::routing::Key,
        text: &str,
    ) -> Option<Changed> {
        use narwhal_host_chrome::panels::dialog::DialogKey;
        use narwhal_ui_core::routing::Key;
        if self.hud.chrome_state.dock_tab != narwhal_host_chrome::DockTab::Library {
            return None;
        }
        let k = match key {
            Key::Ret | Key::NumpadEnter => DialogKey::Enter,
            Key::Esc => DialogKey::Escape,
            Key::BackSpace => DialogKey::Backspace,
            _ => match text.chars().next() {
                Some(c) if !c.is_control() => DialogKey::Char(c),
                _ => DialogKey::Tab { shift: false },
            },
        };
        let changed = self.hud.chrome_state.library.search_key(&k)?;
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

    fn library_insert(&mut self, id: &str, at: Option<[f64; 3]>) -> Result<String, String> {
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
        self.ensure_authority()?;
        let a = self.history.authority.as_mut().expect("set above");
        let path = std::path::Path::new(&asset.source_file);
        let n = match at {
            Some(p) => a.import_at(path, p)?,
            None => a.import(path)?,
        };
        self.history.refresh_all(&mut self.scene.doc)?;
        self.scene.selected.clear();
        self.scene.rebuild();
        self.sync();
        Ok(format!("Inserted {} ({n} objects)", asset.name))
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
        assert!(
            a.hud
                .chrome_state
                .library
                .status
                .starts_with("Save the document first"),
            "{}",
            a.hud.chrome_state.library.status
        );
        let file = dir.join("bracket.3dm");
        typed(&mut a, &format!("Save {}\n", file.display()));
        // Changed since the save: the library would store older content -- refused.
        typed(&mut a, "Line\n0,5,0\n10,5,0\n");
        press(&mut a, Target::LibraryAdd);
        assert!(
            a.hud.chrome_state.library.status.contains("saved file"),
            "{}",
            a.hud.chrome_state.library.status
        );
        typed(&mut a, "Undo\n");
        assert!(!a.is_dirty());
        press(&mut a, Target::LibraryAdd);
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
        // Drag-to-place: pressed on the tile, released over the view -- the asset's
        // origin lands on the construction plane under the pointer.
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
        a.press_with(
            (q[0] + q[2]) / 2.0,
            h as f64 - (q[1] + q[3]) / 2.0,
            false,
            false,
        );
        let k = a.scene.active;
        let cam = a.scene.views[k].camera;
        let (vx, vy) = (cam.x0 + cam.width * 0.3, cam.y0 + cam.height * 0.6);
        let (o, d) = cam.ray(vx, vy);
        let [origin, _, _, z] = cam.cplane;
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let t = dot([origin[0] - o[0], origin[1] - o[1], origin[2] - o[2]], z) / dot(d, z);
        let drop = [o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t];
        let n = undos(&a);
        a.release(vx, vy);
        assert_eq!(undos(&a), n + 1, "one Undo step");
        assert_eq!(a.scene.doc.objects.len(), 3);
        let (lo, hi) = crate::geom::bounds(&a.scene.doc.objects[2].geometry).unwrap();
        // The stored line ran (0,0,0)-(10,0,0): it now starts at the drop point.
        for (got, want) in [(lo, drop), (hi, [drop[0] + 10.0, drop[1], drop[2]])] {
            for i in 0..3 {
                assert!((got[i] - want[i]).abs() < 1e-6, "{got:?} vs {want:?}");
            }
        }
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
        // The filter: All -> Uncategorized -> ... -> All.
        press(&mut a, Target::LibraryCategory);
        assert_eq!(
            a.hud.chrome_state.library.category_id(),
            Some(a.hud.chrome_state.library.categories[0].0.as_str())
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
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let mut overlay = crate::ui::Overlay::new(&gpu, crate::render::UI_FORMAT).unwrap();
        let t = crate::render::Offscreen::new(&gpu, w, h);
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, w, h).unwrap();
        let px = t.read(&gpu);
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
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, w, h).unwrap();
        assert_eq!(a.hud.chrome_state.library.assets[0].image, None);
        assert!(a.hud.failed_images.contains(&bad));
        overlay.paint(&gpu, &mut a.hud, &t.ui_view, w, h).unwrap();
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
        let gpu = crate::render::Gpu::new(None, crate::render::Gpu::instance()).expect("GPU");
        let thumb = a.scene.thumbnail(&gpu, Mode::Shaded, 128, 128);
        assert_eq!(thumb.len(), 128 * 128 * 4);
    }
}
