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
//!
//! All of it goes through `narwhal_host_prefs` (the shared settings API: its path, its
//! typed shared settings and its key-scoped atomic update). A file that exists but is
//! not a JSON object is reported ([`problem`]) and kept aside as `<name>.corrupt` before
//! anything is written over it (OURS): the session starts on defaults, never crashes.
use narwhal_host_prefs as hp;
use narwhal_host_snaps::Modes;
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

/// OURS: the largest saved floating-panel coordinate or size (window pixels) taken as
/// real; far beyond any screen, far below the painter's coordinate limit.
pub const DOCK_FLOAT_LIMIT: f64 = 1e6;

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
        let shared = hp::Prefs::from_map(data);
        Prefs {
            grid_snap: shared.grid_snap,
            ortho: shared.ortho,
            planar: data
                .get("planar")
                .and_then(Value::as_bool)
                .unwrap_or(d.planar),
            gumball: shared.gumball,
            osnap_modes: shared.osnap_modes,
            osnap_disabled: shared.osnap_disabled,
            osnap_project: shared.osnap_project,
            dock_tab: data
                .get("right_dock_tab")
                .and_then(Value::as_str)
                .or_else(|| data.get("inspector").and_then(Value::as_str))
                .map(str::to_string),
            dock_open: data
                .get("right_dock_open")
                .and_then(Value::as_bool)
                .unwrap_or(d.dock_open),
            dock_float: data
                .get("right_dock_float")
                .and_then(Value::as_array)
                .and_then(|a| {
                    let v: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
                    let r: [f64; 4] = v.try_into().ok()?;
                    // OURS: a rectangle no screen holds (|c| > DOCK_FLOAT_LIMIT) is
                    // corrupt; kept, it pushed a coordinate past the painter's range
                    // and the WHOLE chrome stopped drawing (MEASURED 2026-12-23: no
                    // menus, toolbars or command line, "ui draw list: BadArg" each frame).
                    (r.iter()
                        .all(|c| c.is_finite() && c.abs() <= DOCK_FLOAT_LIMIT)
                        && r[2] > 0.0
                        && r[3] > 0.0)
                        .then_some(r)
                }),
            print_settings: data
                .get("print_settings")
                .and_then(Value::as_object)
                .cloned(),
        }
    }

    /// Writes this host's keys into `data`, leaving every other key alone.
    pub fn write_into(&self, data: &mut Map<String, Value>) {
        hp::Prefs {
            grid_snap: self.grid_snap,
            ortho: self.ortho,
            gumball: self.gumball,
            osnap_modes: self.osnap_modes,
            osnap_disabled: self.osnap_disabled,
            osnap_project: self.osnap_project,
        }
        .write_into(data);
        data.insert("planar".into(), self.planar.into());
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
    hp::path().map_err(|e| format!("preferences file: {e}"))
}

/// The preferences in `path` (defaults where absent or invalid).
pub fn load(path: &Path) -> Prefs {
    Prefs::from_map(&read(path))
}

/// MEASURED narwhal3d/ui.py `interface_scale_percent`: the saved `interface_scale`
/// (percent, 0 = Automatic) shared with today's app, or None when absent.
pub fn interface_scale_percent(path: &Path) -> Option<i64> {
    read(path).get("interface_scale").and_then(Value::as_i64)
}

/// The saved View > Text Size and Icon Size keys (#179).
pub const SIZE_KEYS: [&str; 2] = ["text_size", "icon_size"];

/// The saved [`SIZE_KEYS`] percents; 100 where absent or not one of the menu's choices.
pub fn size_percents(path: &Path) -> [i64; 2] {
    let saved = read(path);
    SIZE_KEYS.map(|key| {
        saved
            .get(key)
            .and_then(Value::as_i64)
            .filter(|p| narwhal_host_chrome::SCALE_CHOICES.contains(p))
            .unwrap_or(100)
    })
}

/// MEASURED preferences.py DEFAULTS `show_unavailable` (True): the saved View > Show
/// Unavailable choice.
pub fn show_unavailable(path: &Path) -> bool {
    read(path)
        .get("show_unavailable")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// OURS: the saved axis gizmo choice (`view_gizmo`, Options > View > Viewports and the
/// `ViewGizmo` command); on when absent.
pub fn view_gizmo(path: &Path) -> bool {
    read(path)
        .get("view_gizmo")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// OURS (#1617): the opt-in axis gizmo scope (`view_gizmo_all_panes`, Options >
/// View > Viewports "Axis gizmo in parallel views too"): off when absent, so the
/// gizmo stays in perspective panes only (the project's default); on shows it in
/// parallel panes too. A gizmo click never changes a pane's projection either way.
pub fn view_gizmo_all_panes(path: &Path) -> bool {
    read(path)
        .get("view_gizmo_all_panes")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// OURS (#1815): the saved layout preset -- `(compact_layout, toolbar_labels)`;
/// the chrome's own default (compact, names on hover) for each key that is absent.
pub fn layout_preset(path: &Path) -> (bool, bool) {
    let d = read(path);
    let flag = |k: &str, def: bool| d.get(k).and_then(Value::as_bool).unwrap_or(def);
    let def = narwhal_host_chrome::ChromeState::default();
    (
        flag("compact_layout", def.compact),
        flag("toolbar_labels", def.toolbar_labels),
    )
}

/// OURS: the saved GradientView background (`gradient_view`, and its colours as "#rrggbb"
/// in `gradient_view_top` / `gradient_view_bottom`): off when absent, a missing or
/// invalid colour follows the theme.
pub fn gradient_view(path: &Path) -> crate::render::Gradient {
    use narwhal_command_core::selection::{parse_color, ColorQuery};
    let data = read(path);
    let color = |key: &str| match parse_color(data.get(key)?.as_str()?) {
        Ok(ColorQuery::Rgb(c)) => Some(c),
        _ => None,
    };
    crate::render::Gradient {
        on: data
            .get("gradient_view")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        top: color("gradient_view_top"),
        bottom: color("gradient_view_bottom"),
    }
}

/// Saves the GradientView background ([`gradient_view`]), keeping every other key.
pub fn save_gradient_view(path: &Path, g: &crate::render::Gradient) -> Result<(), String> {
    update(path, |data| {
        data.insert("gradient_view".into(), g.on.into());
        for (key, color) in [
            ("gradient_view_top", g.top),
            ("gradient_view_bottom", g.bottom),
        ] {
            let text = color.map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"));
            data.insert(key.into(), text.map_or(Value::Null, Value::from));
        }
    })
}

/// Writes one shared View preference (`theme`, `interface_scale`, `show_unavailable`,
/// the keys today's app writes) into `path`, keeping every other key.
pub fn save_key(path: &Path, key: &str, value: Value) -> Result<(), String> {
    update(path, |data| {
        data.insert(key.to_owned(), value);
    })
}

/// The whole stored object (empty where missing or corrupt).
pub fn read(path: &Path) -> Map<String, Value> {
    hp::read(path)
}

/// Edits just the caller's keys of the stored object, atomically.
pub fn update(path: &Path, edit: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
    hp::update(path, edit).map_err(|e| {
        format!(
            "preferences file {} could not be written ({e}); not overwritten",
            path.display()
        )
    })
}

/// Saves `prefs` into `path`, keeping every other key.
pub fn save(path: &Path, prefs: &Prefs) -> Result<(), String> {
    update(path, |data| prefs.write_into(data))
}

/// What is wrong with an existing preferences file that reads as defaults (None: it is
/// missing or a JSON object). A corrupt file is copied to `<name>.corrupt` first, so
/// the next write cannot lose what it held.
pub fn problem(path: &Path) -> Option<String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            return Some(format!(
                "preferences file {} could not be read ({e}); using defaults",
                path.display()
            ))
        }
    };
    if matches!(
        serde_json::from_slice::<Value>(&bytes),
        Ok(Value::Object(_))
    ) {
        return None;
    }
    let mut kept = path.as_os_str().to_owned();
    kept.push(".corrupt");
    let kept = PathBuf::from(kept);
    let note = match std::fs::write(&kept, &bytes) {
        Ok(()) => format!("kept as {}", kept.display()),
        Err(e) => format!("not kept: {e}"),
    };
    Some(format!(
        "preferences file {} is corrupt ({note}); using defaults",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_host_snaps::Mode as Snap;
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

    /// Real-HOME hunt: a saved floating panel no screen could hold is ignored (the
    /// panel docks) instead of blanking the whole chrome; an ordinary one, even off a
    /// smaller screen, is kept for `Chrome::float_rect` to pull back on screen.
    #[test]
    fn an_impossible_floating_panel_rectangle_is_ignored() {
        let float = |v: serde_json::Value| {
            Prefs::from_map(json!({ "right_dock_float": v }).as_object().unwrap()).dock_float
        };
        assert_eq!(
            float(json!([1628.8, 468.4, 280.8, 944.84])),
            Some([1628.8, 468.4, 280.8, 944.84])
        );
        assert_eq!(
            float(json!([5000.0, 3000.0, 280.0, 944.0])).map(|r| r[0]),
            Some(5000.0)
        );
        assert_eq!(float(json!([99999, -99999, 10, 1e308])), None);
        assert_eq!(float(json!([1e7, 0, 280, 900])), None);
        assert_eq!(float(json!([0, 0, 280, 0])), None);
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
        let data = read(&f);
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

/// Writes preferences off the UI thread. The atomic replace syncs the file and its
/// folder to disk, which on a busy disk can hold the UI thread for as long as the disk
/// takes (OURS: a click that changes a preference never waits for it). The newest pending snapshot wins
/// (older unwritten ones are dropped); [`Writer::flush`] waits until it is on disk, so
/// a synchronous save never races an older background one.
#[derive(Default)]
pub struct Writer {
    shared: std::sync::Arc<(std::sync::Mutex<WriterState>, std::sync::Condvar)>,
    started: bool,
}

#[derive(Default)]
struct WriterState {
    pending: Option<(PathBuf, Prefs)>,
    busy: bool,
    error: Option<String>,
}

impl Writer {
    /// Queues `prefs` for `path`, replacing any snapshot not yet written.
    pub fn queue(&mut self, path: PathBuf, prefs: Prefs) {
        let (m, cv) = &*self.shared;
        m.lock().unwrap_or_else(|e| e.into_inner()).pending = Some((path, prefs));
        cv.notify_all();
        if !self.started {
            self.started = true;
            let shared = self.shared.clone();
            std::thread::Builder::new()
                .name("prefs-writer".into())
                .spawn(move || loop {
                    let (m, cv) = &*shared;
                    let mut s = m.lock().unwrap_or_else(|e| e.into_inner());
                    while s.pending.is_none() {
                        s = cv.wait(s).unwrap_or_else(|e| e.into_inner());
                    }
                    let (path, prefs) = s.pending.take().expect("pending");
                    s.busy = true;
                    drop(s);
                    let r = save(&path, &prefs);
                    let mut s = m.lock().unwrap_or_else(|e| e.into_inner());
                    s.busy = false;
                    if let Err(e) = r {
                        s.error = Some(e);
                    }
                    cv.notify_all();
                })
                .expect("spawn the preferences writer");
        }
    }

    /// Waits until every queued snapshot is written.
    pub fn flush(&self) {
        let (m, cv) = &*self.shared;
        let mut s = m.lock().unwrap_or_else(|e| e.into_inner());
        while s.pending.is_some() || s.busy {
            s = cv.wait(s).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// A background write's failure, once.
    pub fn take_error(&self) -> Option<String> {
        let (m, _) = &*self.shared;
        m.lock().unwrap_or_else(|e| e.into_inner()).error.take()
    }
}
