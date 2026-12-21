// SPDX-License-Identifier: GPL-3.0-or-later
//! Autosave and crash recovery, following the app's AutoSave settings and file layout
//! (narwhal3d/user_settings.py, narwhal3d/file_commands.py, narwhal3d/autosave.py):
//!
//! * interval: `NARWHAL3D_AUTOSAVE_MINUTES` when set (what the app's autosave tick reads),
//!   else the preferences file's `autosave_minutes` (an integer; a wrong type means the
//!   default), else 20 minutes; `<= 0` switches autosave off;
//! * preferences file and data folder: native/app_paths, the one implementation application_core
//!   uses too (`NARWHAL3D_SETTINGS_FILE`, else the platform's preferences.json; folder
//!   `$NARWHAL3D_DATA_DIR/autosave`, else `~/.local/share/narwhal3d/autosave`);
//! * file: `<model name>_autosave.narwhal` for a saved model, `Untitled_autosave_<stamp>.narwhal`
//!   for an unsaved one (stamped in local time); the newest ten are kept.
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

/// The app's preferences file (native/app_paths, as application_core resolves it).
pub fn app_settings_file() -> Option<PathBuf> {
    narwhal_app_paths::settings_path(
        narwhal_app_paths::Platform::current(),
        None,
        None,
        None,
        None,
    )
    .ok()
}

/// The app's data folder (native/app_paths: narwhal3d file_commands._data_dir).
pub fn app_data_dir() -> PathBuf {
    narwhal_app_paths::data_dir()
}

/// The AutoSave options.
#[derive(Clone, Debug, PartialEq)]
pub struct AutosaveSettings {
    /// Minutes between autosaves; `<= 0` is off.
    pub minutes: f64,
    /// The recovery folder.
    pub folder: PathBuf,
    /// Recovery copies kept (the preferences' `autosave_keep`, 1..=1000; default
    /// [`KEEP`]), as the Python Options dialog's "Recovery copies to keep".
    pub keep: usize,
}

impl AutosaveSettings {
    /// The app's AutoSave settings from its environment and preferences file.
    pub fn from_app() -> Self {
        Self::resolve(
            app_settings_file().as_deref(),
            &app_data_dir(),
            narwhal_app_paths::env_nonempty("NARWHAL3D_AUTOSAVE_MINUTES").as_deref(),
        )
    }
    /// The settings from explicit sources (tests, hosts with their own lookup).
    pub fn resolve(
        settings_file: Option<&Path>,
        data_dir: &Path,
        env_minutes: Option<&str>,
    ) -> Self {
        let from_file = || {
            let text = std::fs::read_to_string(settings_file?).ok()?;
            let value: serde_json::Value = serde_json::from_str(&text).ok()?;
            // an integer, as the app's typed store requires ("20" or 20.5 is the wrong type)
            value.get("autosave_minutes")?.as_i64().map(|m| m as f64)
        };
        let keep = (|| {
            let text = std::fs::read_to_string(settings_file?).ok()?;
            let value: serde_json::Value = serde_json::from_str(&text).ok()?;
            value.get("autosave_keep")?.as_i64()
        })()
        .filter(|k| (1..=1000).contains(k))
        .map_or(KEEP, |k| k as usize);
        let minutes = env_minutes
            .and_then(|m| m.trim().parse::<f64>().ok())
            .filter(|m| m.is_finite())
            .or_else(from_file)
            .unwrap_or(DEFAULT_MINUTES);
        Self {
            minutes,
            folder: data_dir.join("autosave"),
            keep,
        }
    }
    pub fn enabled(&self) -> bool {
        self.minutes > 0.0
    }
    /// The interval (None: off).
    pub fn interval(&self) -> Option<Duration> {
        self.enabled()
            .then(|| Duration::from_secs_f64(self.minutes * 60.0))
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

/// `YYYYmmdd-HHMMSS` of `t` in local time, as the app stamps unsaved autosaves.
pub fn stamp(t: SystemTime) -> Result<String> {
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    crate::ffi::local_stamp(secs)
}

/// The app's autosave file for a document at `path` (None: unsaved) in `folder`.
pub fn recovery_file(folder: &Path, path: Option<&Path>, now: SystemTime) -> Result<PathBuf> {
    let name = match path {
        Some(p) => {
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Untitled".into());
            format!("{stem}_autosave.{RECOVERY_EXTENSION}")
        }
        None => format!("Untitled_autosave_{}.{RECOVERY_EXTENSION}", stamp(now)?),
    };
    Ok(folder.join(name))
}

fn write_recovery(
    snapshot: NarwhalSnapshot,
    file: PathBuf,
    origin: String,
    keep: usize,
) -> Result<()> {
    // The container writer already synchronizes its temporary file, atomically
    // replaces the destination and synchronizes the parent directory. Publishing
    // it through another rename would lose that final directory durability.
    // The origin is stable for this Autosave instance. Write and synchronize it
    // before publishing the recovery container, including on Windows where rename
    // does not replace an existing sidecar.
    use std::io::Write;
    let mut output = std::fs::File::create(origin_file(&file)).map_err(|e| io("origin", e))?;
    output
        .write_all(origin.as_bytes())
        .map_err(|e| io("origin", e))?;
    output.sync_all().map_err(|e| io("origin sync", e))?;
    drop(output);
    snapshot.write(&file)?;
    if let Some(folder) = file.parent() {
        prune(folder, keep.max(1))?;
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
            file: recovery_file(&settings.folder, doc.path(), SystemTime::now())?,
            settings,
            last_save: None,
            saved_revision: Some(doc.revision()),
            started: Instant::now(),
            worker: None,
            failure: None,
        })
    }
    /// Continue owning the admitted recovery file until a clean exit or a Save As.
    /// Opening recovery is not a durable save of the recovered work.
    pub fn resume(settings: AutosaveSettings, doc: &Document, recovery: &Recovery) -> Result<Self> {
        let mut autosave = Self::new(settings, doc)?;
        autosave.file = recovery.file.clone();
        Ok(autosave)
    }
    pub fn settings(&self) -> &AutosaveSettings {
        &self.settings
    }
    /// Change how many recovery copies are kept (clamped to 1..=1000).
    pub fn set_keep(&mut self, keep: usize) {
        self.settings.keep = keep.clamp(1, 1000);
    }
    /// Change the interval (minutes; `<= 0` switches autosave off).
    pub fn set_minutes(&mut self, minutes: f64) -> Result<()> {
        if !minutes.is_finite() {
            return Err(Error::new(
                "refused: the autosave interval must be a number",
            ));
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
                Ok(Err(e)) => {
                    self.saved_revision = None;
                    self.failure = Some(e);
                }
                Err(_) => {
                    self.saved_revision = None;
                    self.failure = Some(Error::new("autosave: the background save panicked"));
                }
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
        let Some(interval) = self.settings.interval() else {
            return Ok(false);
        };
        let since = self.last_save.unwrap_or(self.started);
        if now.saturating_duration_since(since) < interval
            || self.saved_revision == Some(doc.revision())
            || self.busy()
        {
            return Ok(false);
        }
        let (snapshot, _) = doc.narwhal_snapshot()?;
        let (file, origin, keep) = (self.file.clone(), origin_of(doc), self.settings.keep);
        self.worker = Some(std::thread::spawn(move || {
            write_recovery(snapshot, file, origin, keep)
        }));
        self.saved_revision = Some(doc.revision());
        self.last_save = Some(now);
        Ok(true)
    }
    /// Wait for a running background save; returns its result.
    pub fn wait(&mut self) -> Result<()> {
        if let Some(w) = self.worker.take() {
            match w.join() {
                Ok(Err(e)) => {
                    self.saved_revision = None;
                    return Err(e);
                }
                Ok(Ok(())) => {}
                Err(_) => {
                    self.saved_revision = None;
                    return Err(Error::new("autosave: the background save panicked"));
                }
            }
        }
        self.failure.take().map_or(Ok(()), Err)
    }
    /// Write the recovery copy now, on this thread (e.g. an unapproved exit).
    pub fn save_now(&mut self, doc: &Document) -> Result<()> {
        self.wait()?;
        let (snapshot, _) = doc.narwhal_snapshot()?;
        write_recovery(
            snapshot,
            self.file.clone(),
            origin_of(doc),
            self.settings.keep,
        )?;
        self.saved_revision = Some(doc.revision());
        Ok(())
    }
    /// After the document was saved under a (new) path: recover into that path's file.
    pub fn document_saved(&mut self, doc: &Document) -> Result<()> {
        self.wait()?;
        self.discard()?;
        self.file = recovery_file(&self.settings.folder, doc.path(), SystemTime::now())?;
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
    doc.path()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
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
        if !file.is_file() || file.extension().and_then(|e| e.to_str()) != Some(RECOVERY_EXTENSION)
        {
            continue;
        }
        let saved = std::fs::metadata(&file)
            .and_then(|m| m.modified())
            .map_err(|e| io("recovery file", e))?;
        let original = std::fs::read_to_string(origin_file(&file))
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let original_is_newer = original
            .as_ref()
            .and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
            .is_some_and(|t| t > saved);
        out.push(Recovery {
            file,
            original,
            saved,
            original_is_newer,
        });
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.saved));
    Ok(out)
}

impl Document {
    /// Open a recovery file: the recovered document, carrying its original path (if any)
    /// and marked modified (the recovered work is not saved yet). Its Undo history starts
    /// empty.
    pub fn open_recovery(recovery: &Recovery) -> Result<Self> {
        Self::open_recovery_staged(recovery, &recovery.file)
    }

    /// [`Document::open_recovery`] reading a verified staged copy of `recovery.file`
    /// (the native load payload executor, #1136): the same reader and recovered state.
    pub fn open_recovery_staged(recovery: &Recovery, stage: &Path) -> Result<Self> {
        let mut doc = Document::open_narwhal(stage)?;
        doc.set_recovered(recovery.original.clone());
        Ok(doc)
    }
}
