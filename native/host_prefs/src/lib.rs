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
use narwhal_host_snaps::Mode as Snap;
pub use narwhal_host_snaps::Modes;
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
pub fn path() -> Result<PathBuf, &'static str> {
    us::preferences_path()
}

/// The preferences in `path` (defaults where absent or invalid).
pub fn load(path: &Path) -> Prefs {
    Prefs::from_map(&read(path))
}

/// Saves `prefs` into `path`, keeping every other key.
pub fn save(path: &Path, prefs: &Prefs) -> Result<(), &'static str> {
    update(path, |data| prefs.write_into(data))
}

/// The full stored object, without applying any preference owner's validation.
pub fn read(path: &Path) -> Map<String, Value> {
    us::read_preferences(path)
}

/// Atomically edit the latest stored object. Change only keys your caller owns;
/// validation of those keys belongs to their owner. Do not re-enter this API
/// from `edit`, which runs under the settings lock.
pub fn update(path: &Path, edit: impl FnOnce(&mut Map<String, Value>)) -> Result<(), &'static str> {
    us::update_preferences(path, edit)
}

/// The established app's schema defaults, separate from stored data. Never
/// write this entire map back in place of a key-scoped update.
pub fn defaults() -> Map<String, Value> {
    serde_json::from_str(include_str!("defaults.json")).expect("checked app defaults object")
}
