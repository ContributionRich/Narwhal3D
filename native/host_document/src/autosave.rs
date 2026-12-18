// SPDX-License-Identifier: GPL-3.0-or-later
//! Autosave and crash recovery, following the app's AutoSave settings and file layout
//! (narwhal3d/user_settings.py, narwhal3d/file_commands.py, narwhal3d/autosave.py):
//!
//! * interval: `NARWHAL3D_AUTOSAVE_MINUTES` when set (what the app's autosave tick reads),
//!   else the preferences file's `autosave_minutes` (an integer; a wrong type means the
//!   default), else 20 minutes; `<= 0` switches autosave off;
//! * preferences file: `NARWHAL3D_SETTINGS_FILE`, else `%APPDATA%\Narwhal3D\preferences.json`
//!   (Windows) or `$XDG_CONFIG_HOME/narwhal3d/preferences.json` (`~/.config` by default);
//! * folder: `$NARWHAL3D_DATA_DIR/autosave`, else `~/.local/share/narwhal3d/autosave`;
//! * file: `<model name>_autosave.narwhal` for a saved model, `Untitled_autosave_<stamp>.narwhal`
//!   for an unsaved one (the stamp is UTC here; OURS); the newest ten are kept.
//!
//! [`Autosave::tick`] (the host's idle loop) takes a cheap [`NarwhalSnapshot`] on the calling
//! thread and serialises + writes it on a worker thread, so the UI never waits for the save.
//! A busy worker declines the tick (tried again at the next one), as the app's AutoSave
//! does. A recovery save never touches the Undo history, the dirty flag or the path; it is
//! written to a temporary file and renamed. OURS: a sidecar `<file>.origin` records the
//! document's path for [`pending_recoveries`]; [`Autosave::finish`] (clean exit) deletes the
//! recovery file.
use crate::narwhal::NarwhalSnapshot;
use crate::{Document, Error, Result};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// The extension of recovery files (the app's native document extension).
pub const RECOVERY_EXTENSION: &str = "narwhal";
/// The app's default interval in minutes (narwhal3d/user_settings.py DEFAULTS).
pub const DEFAULT_MINUTES: f64 = 20.0;
/// Recovery files kept in the folder (the app keeps the newest ten).
pub const KEEP: usize = 10;

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}
fn home() -> Option<PathBuf> {
    env_nonempty("HOME").or_else(|| env_nonempty("USERPROFILE")).map(PathBuf::from)
}

/// The app's preferences file (as application_core's settings-path resolution).
pub fn app_settings_file() -> Option<PathBuf> {
    if let Some(p) = env_nonempty("NARWHAL3D_SETTINGS_FILE") {
        return Some(match p.strip_prefix("~/") {
            Some(rest) => home()?.join(rest),
            None if p == "~" => home()?,
            None => PathBuf::from(p),
        });
    }
    if cfg!(windows) {
        let base = env_nonempty("APPDATA").map(PathBuf::from).or_else(|| home().map(|h| h.join("AppData").join("Roaming")))?;
        return Some(base.join("Narwhal3D").join("preferences.json"));
    }
    let base = env_nonempty("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".config")))?;
    Some(base.join("narwhal3d").join("preferences.json"))
}

/// The app's data folder (file_commands._data_dir).
pub fn app_data_dir() -> PathBuf {
    env_nonempty("NARWHAL3D_DATA_DIR").map(PathBuf::from)
        .unwrap_or_else(|| home().unwrap_or_default().join(".local").join("share").join("narwhal3d"))
}

/// The AutoSave options.
#[derive(Clone, Debug, PartialEq)]
pub struct AutosaveSettings {
    /// Minutes between autosaves; `<= 0` is off.
    pub minutes: f64,
    /// The recovery folder.
    pub folder: PathBuf,
}

impl AutosaveSettings {
    /// The app's AutoSave settings from its environment and preferences file.
    pub fn from_app() -> Self {
        Self::resolve(app_settings_file().as_deref(), &app_data_dir(), env_nonempty("NARWHAL3D_AUTOSAVE_MINUTES").as_deref())
    }
    /// The settings from explicit sources (tests, hosts with their own lookup).
    pub fn resolve(settings_file: Option<&Path>, data_dir: &Path, env_minutes: Option<&str>) -> Self {
        let from_file = || {
            let text = std::fs::read_to_string(settings_file?).ok()?;
            let value: serde_json::Value = serde_json::from_str(&text).ok()?;
            // an integer, as the app's typed store requires ("20" or 20.5 is the wrong type)
            value.get("autosave_minutes")?.as_i64().map(|m| m as f64)
        };
        let minutes = env_minutes.and_then(|m| m.trim().parse::<f64>().ok()).filter(|m| m.is_finite())
            .or_else(from_file).unwrap_or(DEFAULT_MINUTES);
        Self { minutes, folder: data_dir.join("autosave") }
    }
    pub fn enabled(&self) -> bool {
        self.minutes > 0.0
    }
    /// The interval (None: off).
    pub fn interval(&self) -> Option<Duration> {
        self.enabled().then(|| Duration::from_secs_f64(self.minutes * 60.0))
    }
}

/// A recovery file left by a session that did not exit cleanly.
#[derive(Clone, Debug, PartialEq)]
pub struct Recovery {
    pub file: PathBuf,
    /// The document it recovers (None: untitled, or written by a session that kept no origin).
    pub original: Option<PathBuf>,
    pub saved: SystemTime,
    /// The original file is newer than the recovery (it was saved after the crash point).
    pub original_is_newer: bool,
}

fn io(what: &str, e: std::io::Error) -> Error {
    Error::new(format!("autosave: {what}: {e}"))
}

fn origin_file(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".origin");
    PathBuf::from(s)
}

/// `YYYYmmdd-HHMMSS` (UTC) of `t`.
fn stamp(t: SystemTime) -> String {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// The app's autosave file for a document at `path` (None: unsaved) in `folder`.
pub fn recovery_file(folder: &Path, path: Option<&Path>, now: SystemTime) -> PathBuf {
    let name = match path {
        Some(p) => {
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Untitled".into());
            format!("{stem}_autosave.{RECOVERY_EXTENSION}")
        }
        None => format!("Untitled_autosave_{}.{RECOVERY_EXTENSION}", stamp(now)),
    };
    folder.join(name)
}

fn write_recovery(snapshot: NarwhalSnapshot, file: PathBuf, origin: String) -> Result<()> {
    let mut tmp = file.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    snapshot.write(&tmp)?;
    std::fs::write(origin_file(&file), origin).map_err(|e| io("origin", e))?;
    std::fs::rename(&tmp, &file).map_err(|e| io("rename", e))?;
    if let Some(folder) = file.parent() {
        prune(folder, KEEP)?;
    }
    Ok(())
}

/// Keep the newest `keep` recovery files in `folder` (with their origins); delete the rest.
pub fn prune(folder: &Path, keep: usize) -> Result<Vec<PathBuf>> {
    let mut removed = Vec::new();
    for r in pending_recoveries(folder)?.into_iter().skip(keep) {
        let _ = std::fs::remove_file(origin_file(&r.file));
        std::fs::remove_file(&r.file).map_err(|e| io("prune", e))?;
        removed.push(r.file);
    }
    Ok(removed)
}

/// One document's autosave state.
#[derive(Debug)]
pub struct Autosave {
    settings: AutosaveSettings,
    file: PathBuf,
    last_save: Option<Instant>,
    saved_revision: Option<u64>,
    started: Instant,
    worker: Option<JoinHandle<Result<()>>>,
    failure: Option<Error>,
}

impl Autosave {
    /// Autosave for `doc` with the AutoSave `settings`.
    pub fn new(settings: AutosaveSettings, doc: &Document) -> Result<Self> {
        if settings.enabled() {
            std::fs::create_dir_all(&settings.folder).map_err(|e| io("recovery folder", e))?;
        }
        Ok(Self {
            file: recovery_file(&settings.folder, doc.path(), SystemTime::now()),
            settings,
            last_save: None,
            saved_revision: Some(doc.revision()),
            started: Instant::now(),
            worker: None,
            failure: None,
        })
    }
    pub fn settings(&self) -> &AutosaveSettings {
        &self.settings
    }
    /// Change the interval (minutes; `<= 0` switches autosave off).
    pub fn set_minutes(&mut self, minutes: f64) -> Result<()> {
        if !minutes.is_finite() {
            return Err(Error::new("refused: the autosave interval must be a number"));
        }
        self.settings.minutes = minutes;
        if self.settings.enabled() {
            std::fs::create_dir_all(&self.settings.folder).map_err(|e| io("recovery folder", e))?;
        }
        Ok(())
    }
    /// This document's recovery file.
    pub fn file(&self) -> &Path {
        &self.file
    }
    /// A background write is running.
    pub fn busy(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| !w.is_finished())
    }
    fn reap(&mut self) {
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            let result = self.worker.take().expect("worker").join();
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => self.failure = Some(e),
                Err(_) => self.failure = Some(Error::new("autosave: the background save panicked")),
            }
        }
    }
    /// When autosave is on, the document changed since the last recovery save and the
    /// interval has passed at `now`: snapshot the document here and write it on a worker
    /// thread. Returns whether a save started. A running save declines (the next tick tries
    /// again). A failed background save is returned by the next tick.
    pub fn tick(&mut self, doc: &Document, now: Instant) -> Result<bool> {
        self.reap();
        if let Some(e) = self.failure.take() {
            return Err(e);
        }
        let Some(interval) = self.settings.interval() else { return Ok(false) };
        let since = self.last_save.unwrap_or(self.started);
        if now.saturating_duration_since(since) < interval || self.saved_revision == Some(doc.revision()) || self.busy() {
            return Ok(false);
        }
        let (snapshot, _) = doc.narwhal_snapshot()?;
        let (file, origin) = (self.file.clone(), origin_of(doc));
        self.worker = Some(std::thread::spawn(move || write_recovery(snapshot, file, origin)));
        self.saved_revision = Some(doc.revision());
        self.last_save = Some(now);
        Ok(true)
    }
    /// Wait for a running background save; returns its result.
    pub fn wait(&mut self) -> Result<()> {
        if let Some(w) = self.worker.take() {
            match w.join() {
                Ok(r) => r?,
                Err(_) => return Err(Error::new("autosave: the background save panicked")),
            }
        }
        self.failure.take().map_or(Ok(()), Err)
    }
    /// Write the recovery copy now, on this thread (e.g. an unapproved exit).
    pub fn save_now(&mut self, doc: &Document) -> Result<()> {
        self.wait()?;
        let (snapshot, _) = doc.narwhal_snapshot()?;
        write_recovery(snapshot, self.file.clone(), origin_of(doc))?;
        self.saved_revision = Some(doc.revision());
        Ok(())
    }
    /// After the document was saved under a (new) path: recover into that path's file.
    pub fn document_saved(&mut self, doc: &Document) -> Result<()> {
        self.wait()?;
        self.discard()?;
        self.file = recovery_file(&self.settings.folder, doc.path(), SystemTime::now());
        self.saved_revision = Some(doc.revision());
        Ok(())
    }
    /// A clean exit (or a closed document): any running save finishes, then the recovery
    /// file is deleted.
    pub fn finish(mut self) -> Result<()> {
        let waited = self.wait();
        self.discard()?;
        waited
    }
    fn discard(&mut self) -> Result<()> {
        for f in [self.file.clone(), origin_file(&self.file)] {
            match std::fs::remove_file(&f) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io("cleanup", e)),
            }
        }
        Ok(())
    }
}

fn origin_of(doc: &Document) -> String {
    doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Recovery files left in `folder` (a session that did not exit cleanly), newest first.
pub fn pending_recoveries(folder: &Path) -> Result<Vec<Recovery>> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(folder) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(io("recovery folder", e)),
    };
    for entry in entries {
        let file = entry.map_err(|e| io("recovery folder", e))?.path();
        if !file.is_file() || file.extension().and_then(|e| e.to_str()) != Some(RECOVERY_EXTENSION) {
            continue;
        }
        let saved = std::fs::metadata(&file).and_then(|m| m.modified()).map_err(|e| io("recovery file", e))?;
        let original = std::fs::read_to_string(origin_file(&file)).ok().filter(|s| !s.is_empty()).map(PathBuf::from);
        let original_is_newer = original.as_ref()
            .and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
            .is_some_and(|t| t > saved);
        out.push(Recovery { file, original, saved, original_is_newer });
    }
    out.sort_by(|a, b| b.saved.cmp(&a.saved));
    Ok(out)
}

impl Document {
    /// Open a recovery file: the recovered document, carrying its original path (if any)
    /// and marked modified (the recovered work is not saved yet). Its Undo history starts
    /// empty.
    pub fn open_recovery(recovery: &Recovery) -> Result<Self> {
        let mut doc = Document::open_narwhal(&recovery.file)?;
        doc.set_recovered(recovery.original.clone());
        Ok(doc)
    }
}
