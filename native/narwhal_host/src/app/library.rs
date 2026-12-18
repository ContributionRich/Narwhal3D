// SPDX-License-Identifier: GPL-3.0-or-later
//! The Library panel's host side, through the library engine (`native/library_core`,
//! the one store the Blender host uses too: JSON request on stdin, protocol
//! "narwhal-library-core 1"). No other storage and no fallback: when the engine is
//! missing the panel says so.
//!
//! * the catalog fills the panel ([`App::library_refresh`]);
//! * a tile inserts the asset's file as ONE Undo step (the same exact import Import
//!   uses: STEP as OCCT masters, .3dm / .narwhal as loose objects) -- OURS: placed as
//!   stored, no point pick;
//! * "Add current file" stores the saved document file in the filtered category
//!   (Uncategorized for All), with the file's own preview image as its thumbnail
//!   (OURS: a plain grey tile when the file has none -- the engine requires one).
//!
//! Engine: `NARWHAL_LIBRARY_CORE`, else `runtime/linux-x86_64/bin` (packaged), else
//! `native/library_core/target/release`. Library folder: `NARWHAL_LIBRARY_ROOT`, else
//! `$XDG_DATA_HOME/Narwhal3D/library` (absolute only) or `~/.local/share/...`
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
    if let Some(p) = std::env::var_os("NARWHAL_LIBRARY_ROOT") {
        return PathBuf::from(p);
    }
    let xdg = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    xdg.unwrap_or_else(|| home.join(".local/share"))
        .join("Narwhal3D/library")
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
        match request("catalog", json!({"query": ""})) {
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
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if p.category.is_some_and(|k| k >= p.categories.len()) {
                    p.category = None;
                }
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
            ChromeAction::LibraryInsert(id) => {
                let msg = self.library_insert(id);
                self.hud.chrome_state.library.status = match &msg {
                    Ok(m) | Err(m) => m.clone(),
                };
                Some(Changed {
                    redraw: true,
                    geometry: false,
                    upload: true,
                })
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

    fn library_insert(&mut self, id: &str) -> Result<String, String> {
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
        let n = a.import(std::path::Path::new(&asset.source_file))?;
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
            a.click((q[0] + q[2]) / 2.0, h as f64 - (q[1] + q[3]) / 2.0);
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
        // The filter: All -> Uncategorized -> ... -> All.
        press(&mut a, Target::LibraryCategory);
        assert_eq!(
            a.hud.chrome_state.library.category_id(),
            Some(a.hud.chrome_state.library.categories[0].0.as_str())
        );
        std::env::remove_var("NARWHAL_LIBRARY_ROOT");
        std::fs::remove_dir_all(&dir).ok();
    }
}
