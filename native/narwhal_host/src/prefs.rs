// SPDX-License-Identifier: GPL-3.0-or-later
//! User preferences the native host keeps between sessions, in the app's preferences
//! file (`narwhal_app_paths::settings_path`, the file application_core's user settings
//! and the Blender host use). The keys and defaults are the shared ones
//! (`narwhal3d/preferences.py` DEFAULTS), so both hosts agree: `grid_snap`, `ortho`,
//! `gumball`, `osnap_modes`, `osnap_disabled`, `osnap_project`.
//!
//! Read like application_core's `read_json`: a missing, corrupt or non-object file reads
//! as empty, and a value of the wrong type (or an unknown snap name) is that key's
//! default. Written read-modify-write: every other key is kept, an existing file that
//! cannot be READ (permissions, a folder in its place) is refused rather than replaced,
//! and the new file replaces the old atomically (sibling temp + rename).
//!
//! Not linked to application_core itself: its `serde =1.0.229` pin (a yanked release)
//! cannot share a lock file with this crate's `serde 1.0.230`.
use narwhal_host_snaps::{Mode as Snap, Modes};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub grid_snap: bool,
    pub ortho: bool,
    pub gumball: bool,
    pub osnap_modes: Modes,
    pub osnap_disabled: bool,
    pub osnap_project: bool,
}

impl Default for Prefs {
    /// The shared defaults (preferences.py DEFAULTS).
    fn default() -> Self {
        Prefs {
            grid_snap: false,
            ortho: false,
            gumball: true,
            osnap_modes: Modes::of(&narwhal_host_snaps::DEFAULT_ENABLED),
            osnap_disabled: false,
            osnap_project: false,
        }
    }
}

impl Prefs {
    /// The preferences in `data`; each missing or invalid key keeps its default.
    pub fn from_map(data: &Map<String, Value>) -> Self {
        let d = Prefs::default();
        let flag = |k: &str, def: bool| data.get(k).and_then(Value::as_bool).unwrap_or(def);
        let modes = data
            .get("osnap_modes")
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .map(|v| v.as_str().and_then(Snap::parse))
                    .collect::<Option<Vec<_>>>()
            })
            .map(|v| Modes::of(&v))
            .unwrap_or(d.osnap_modes);
        Prefs {
            grid_snap: flag("grid_snap", d.grid_snap),
            ortho: flag("ortho", d.ortho),
            gumball: flag("gumball", d.gumball),
            osnap_modes: modes,
            osnap_disabled: flag("osnap_disabled", d.osnap_disabled),
            osnap_project: flag("osnap_project", d.osnap_project),
        }
    }

    /// Writes this host's keys into `data`, leaving every other key alone.
    pub fn write_into(&self, data: &mut Map<String, Value>) {
        data.insert("grid_snap".into(), self.grid_snap.into());
        data.insert("ortho".into(), self.ortho.into());
        data.insert("gumball".into(), self.gumball.into());
        let names: Vec<Value> = self.osnap_modes.iter().map(|m| m.label().into()).collect();
        data.insert("osnap_modes".into(), Value::Array(names));
        data.insert("osnap_disabled".into(), self.osnap_disabled.into());
        data.insert("osnap_project".into(), self.osnap_project.into());
    }
}

/// The app's preferences file (`NARWHAL3D_SETTINGS_FILE`, else the platform location).
pub fn path() -> Result<PathBuf, String> {
    let p = narwhal_app_paths::Platform::current();
    narwhal_app_paths::settings_path(p, None, None, None, None)
        .map_err(|e| format!("preferences file: {e}"))
}

/// The file's JSON object. `for_write`: an existing file that cannot be read is an
/// error (a missing one is empty); otherwise anything unreadable is empty.
fn read(path: &Path, for_write: bool) -> Result<Map<String, Value>, String> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(match serde_json::from_slice(&bytes) {
            Ok(Value::Object(m)) => m,
            _ => Map::new(),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || !for_write => Ok(Map::new()),
        Err(e) => Err(format!(
            "preferences file {} is unreadable ({e}); not overwritten",
            path.display()
        )),
    }
}

/// The preferences in `path` (defaults where absent or invalid).
pub fn load(path: &Path) -> Prefs {
    Prefs::from_map(&read(path, false).unwrap_or_default())
}

/// Saves `prefs` into `path`, keeping every other key; unchanged content is not
/// rewritten.
pub fn save(path: &Path, prefs: &Prefs) -> Result<(), String> {
    let mut data = read(path, true)?;
    let before = data.clone();
    prefs.write_into(&mut data);
    if data == before && path.exists() {
        return Ok(());
    }
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| format!("preferences folder: {e}"))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("preferences.json");
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let bytes = serde_json::to_vec_pretty(&Value::Object(data)).map_err(|e| e.to_string())?;
    let written = (|| {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("preferences file {}: {e}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch(label: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nh-prefs-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn invalid_values_keep_their_defaults() {
        let m = json!({"ortho": "yes", "gumball": false, "osnap_modes": ["End", "Bogus"],
            "grid_snap": true})
        .as_object()
        .cloned()
        .unwrap();
        let p = Prefs::from_map(&m);
        assert!(!p.ortho, "a string is not a bool: the default");
        assert!(!p.gumball);
        assert!(p.grid_snap);
        assert_eq!(
            p.osnap_modes,
            Prefs::default().osnap_modes,
            "an unknown snap name"
        );
        let m = json!({"osnap_modes": ["Near", "Tan"]})
            .as_object()
            .cloned()
            .unwrap();
        assert_eq!(
            Prefs::from_map(&m).osnap_modes,
            Modes::of(&[Snap::Near, Snap::Tan])
        );
    }

    #[test]
    fn save_keeps_other_keys_and_refuses_an_unreadable_file() {
        let d = scratch("save");
        let f = d.join("cfg").join("preferences.json");
        assert_eq!(load(&f), Prefs::default(), "missing: defaults");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, br#"{"theme":"dark","ai_config":{"model":"m"}}"#).unwrap();
        let p = Prefs {
            ortho: true,
            osnap_modes: Modes::of(&[Snap::Int]),
            ..Prefs::default()
        };
        save(&f, &p).unwrap();
        let data = read(&f, false).unwrap();
        assert_eq!(data["theme"], json!("dark"));
        assert_eq!(data["ai_config"], json!({"model": "m"}));
        assert_eq!(data["osnap_modes"], json!(["Int"]));
        assert_eq!(load(&f), p);
        let entries = std::fs::read_dir(f.parent().unwrap()).unwrap().count();
        assert_eq!(entries, 1, "no temp file left behind");
        // A folder where the file should be: refused, never replaced.
        let g = d.join("dir.json");
        std::fs::create_dir(&g).unwrap();
        assert!(save(&g, &p).unwrap_err().contains("not overwritten"));
        assert!(g.is_dir());
        // A corrupt file reads as empty (application_core's rule) and is replaced.
        std::fs::write(&f, b"{not json").unwrap();
        assert_eq!(load(&f), Prefs::default());
        save(&f, &p).unwrap();
        assert_eq!(load(&f), p);
        std::fs::remove_dir_all(&d).ok();
    }
}
