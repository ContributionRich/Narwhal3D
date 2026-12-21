// SPDX-License-Identifier: GPL-3.0-or-later
//! User preferences the native host keeps between sessions, in the app's preferences
//! file (application_core's user settings: the same file and code its C ABI
//! and the Blender host use). The keys and defaults are the shared ones
//! (`narwhal3d/preferences.py` DEFAULTS), so both hosts agree: `grid_snap`, `ortho`,
//! `gumball`, `osnap_modes`, `osnap_disabled`, `osnap_project`.
//!
//! Read and written through application_core's user settings (the same code and lock
//! as its C ABI): a missing, corrupt or non-object file reads as empty, and a value of
//! the wrong type (or an unknown snap name) is that key's default. Writes keep every
//! other key, refuse an existing file that cannot be read, and replace atomically.
use narwhal_application_core::user_settings as us;
use narwhal_host_snaps::{Mode as Snap, Modes};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub grid_snap: bool,
    pub ortho: bool,
    pub planar: bool,
    pub gumball: bool,
    pub osnap_modes: Modes,
    pub osnap_disabled: bool,
    pub osnap_project: bool,
    /// The right dock's open panel, by its tab name (`right_dock_tab`; OURS: the
    /// Blender host always opens on Layers). None or an unknown name: Layers.
    pub dock_tab: Option<String>,
    /// The dock panel is open (`right_dock_open`; OURS). Default open.
    pub dock_open: bool,
    /// The panel is undocked, floating at `[x, y_top, width, height]` in window
    /// pixels (`right_dock_float`; OURS). None or invalid: docked.
    pub dock_float: Option<[f64; 4]>,
    /// The Print dialog's remembered settings (`print_settings`, the shared key the
    /// Python dialog writes; `PrintSettings::to_saved`). None: never printed.
    pub print_settings: Option<Map<String, Value>>,
}

impl Default for Prefs {
    /// The shared defaults (preferences.py DEFAULTS).
    fn default() -> Self {
        Prefs {
            grid_snap: false,
            ortho: false,
            planar: false,
            gumball: true,
            osnap_modes: Modes::of(&narwhal_host_snaps::DEFAULT_ENABLED),
            osnap_disabled: false,
            osnap_project: false,
            dock_tab: None,
            dock_open: true,
            dock_float: None,
            print_settings: None,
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
            planar: flag("planar", d.planar),
            gumball: flag("gumball", d.gumball),
            osnap_modes: modes,
            osnap_disabled: flag("osnap_disabled", d.osnap_disabled),
            osnap_project: flag("osnap_project", d.osnap_project),
            // Migration: today's app stores the open panel as `inspector` (same tab
            // names). Until this host writes its own `right_dock_tab`, honour that.
            dock_tab: data
                .get("right_dock_tab")
                .and_then(Value::as_str)
                .or_else(|| data.get("inspector").and_then(Value::as_str))
                .map(str::to_string),
            dock_open: flag("right_dock_open", d.dock_open),
            dock_float: data
                .get("right_dock_float")
                .and_then(Value::as_array)
                .and_then(|a| {
                    let v: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
                    let r: [f64; 4] = v.try_into().ok()?;
                    (r.iter().all(|c| c.is_finite()) && r[2] > 0.0 && r[3] > 0.0).then_some(r)
                }),
            print_settings: data
                .get("print_settings")
                .and_then(Value::as_object)
                .cloned(),
        }
    }

    /// Writes this host's keys into `data`, leaving every other key alone.
    pub fn write_into(&self, data: &mut Map<String, Value>) {
        data.insert("grid_snap".into(), self.grid_snap.into());
        data.insert("ortho".into(), self.ortho.into());
        data.insert("planar".into(), self.planar.into());
        data.insert("gumball".into(), self.gumball.into());
        let names: Vec<Value> = self.osnap_modes.iter().map(|m| m.label().into()).collect();
        data.insert("osnap_modes".into(), Value::Array(names));
        data.insert("osnap_disabled".into(), self.osnap_disabled.into());
        data.insert("osnap_project".into(), self.osnap_project.into());
        if let Some(t) = &self.dock_tab {
            data.insert("right_dock_tab".into(), t.as_str().into());
            // Keep today's app's key in step (it validates the same six names).
            data.insert("inspector".into(), t.as_str().into());
        }
        data.insert("right_dock_open".into(), self.dock_open.into());
        let float = match self.dock_float {
            Some(r) => Value::Array(r.iter().map(|&c| c.into()).collect()),
            None => Value::Null,
        };
        data.insert("right_dock_float".into(), float);
        if let Some(p) = &self.print_settings {
            data.insert("print_settings".into(), Value::Object(p.clone()));
        }
    }
}

/// The app's preferences file (`NARWHAL3D_SETTINGS_FILE`, else the platform location).
pub fn path() -> Result<PathBuf, String> {
    us::preferences_path().map_err(|e| format!("preferences file: {e}"))
}

/// The preferences in `path` (defaults where absent or invalid).
pub fn load(path: &Path) -> Prefs {
    Prefs::from_map(&us::read_preferences(path))
}

/// MEASURED narwhal3d/ui.py `interface_scale_percent`: the saved `interface_scale`
/// (percent, 0 = Automatic) shared with today's app, or None when absent.
pub fn interface_scale_percent(path: &Path) -> Option<i64> {
    us::read_preferences(path)
        .get("interface_scale")
        .and_then(Value::as_i64)
}

/// MEASURED preferences.py DEFAULTS `show_unavailable` (True): the saved View > Show
/// Unavailable choice.
pub fn show_unavailable(path: &Path) -> bool {
    us::read_preferences(path)
        .get("show_unavailable")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// Writes one shared View preference (`theme`, `interface_scale`, `show_unavailable`,
/// the keys today's app writes) into `path`, keeping every other key.
pub fn save_key(path: &Path, key: &str, value: Value) -> Result<(), String> {
    us::update_preferences(path, |data| {
        data.insert(key.to_owned(), value);
    })
    .map_err(|e| {
        format!(
            "preferences file {} could not be written ({e}); not overwritten",
            path.display()
        )
    })
}

/// Saves `prefs` into `path`, keeping every other key.
pub fn save(path: &Path, prefs: &Prefs) -> Result<(), String> {
    us::update_preferences(path, |data| prefs.write_into(data)).map_err(|e| {
        format!(
            "preferences file {} could not be written ({e}); not overwritten",
            path.display()
        )
    })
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

    /// P-A4: today's app's `inspector` choice opens the same panel here; this host's
    /// own key wins once written, and writing keeps both keys in step.
    #[test]
    fn the_inspector_choice_of_todays_app_migrates() {
        let m = json!({"inspector": "Library"});
        assert_eq!(
            Prefs::from_map(m.as_object().unwrap()).dock_tab.as_deref(),
            Some("Library")
        );
        let m = json!({"inspector": "Library", "right_dock_tab": "Display"});
        let p = Prefs::from_map(m.as_object().unwrap());
        assert_eq!(p.dock_tab.as_deref(), Some("Display"));
        let mut out = Map::new();
        p.write_into(&mut out);
        assert_eq!(out["inspector"], "Display");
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
        let data = us::read_preferences(&f);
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
