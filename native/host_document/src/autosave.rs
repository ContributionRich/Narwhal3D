// SPDX-License-Identifier: GPL-3.0-or-later
//! Autosave and crash recovery (OURS: our own rules, documented here).
//!
//! The host calls [`Autosave::tick`] from its idle loop. When the document changed since the
//! last recovery save and `interval` has passed, the whole document is written as a
//! `.narwhal` (exact masters included) to its recovery file. A recovery save never touches
//! the Undo history, the dirty flag or the document's own path, and is written to a
//! temporary file then renamed, so a crash mid-write never leaves a torn recovery file.
//!
//! Recovery files live in one directory (the host chooses it). A document's recovery file
//! is `<stem>-<16 hex of the path's hash>.narwhal-recovery` (untitled documents:
//! `untitled-<random>`), with a sidecar `.origin` holding the document's own path. A clean
//! exit calls [`Autosave::finish`], which deletes both; anything still there at the next
//! start is a crash, listed by [`pending_recoveries`].
use crate::{Document, Error, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// The extension of every recovery file.
pub const RECOVERY_EXTENSION: &str = "narwhal-recovery";
/// The default interval (OURS).
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// One document's autosave state.
#[derive(Debug)]
pub struct Autosave {
    interval: Duration,
    file: PathBuf,
    last_save: Option<Instant>,
    saved_revision: Option<u64>,
    started: Instant,
}

/// A recovery file left by a session that did not exit cleanly.
#[derive(Clone, Debug, PartialEq)]
pub struct Recovery {
    pub file: PathBuf,
    /// The document it recovers (None: an untitled document).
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

/// The recovery file a document at `path` uses in `dir` (None: untitled).
pub fn recovery_file(dir: &Path, path: Option<&Path>) -> PathBuf {
    match path {
        Some(p) => {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            p.hash(&mut h);
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "document".into());
            dir.join(format!("{stem}-{:016x}.{RECOVERY_EXTENSION}", h.finish()))
        }
        None => dir.join(format!("untitled-{}.{RECOVERY_EXTENSION}", crate::Id::new_random().to_uuid_string())),
    }
}

impl Autosave {
    /// Autosave for `doc` into `dir` every `interval` (refused when zero).
    pub fn new(dir: &Path, doc: &Document, interval: Duration) -> Result<Self> {
        if interval.is_zero() {
            return Err(Error::new("refused: the autosave interval must be positive"));
        }
        std::fs::create_dir_all(dir).map_err(|e| io("recovery directory", e))?;
        Ok(Self {
            interval,
            file: recovery_file(dir, doc.path()),
            last_save: None,
            saved_revision: Some(doc.revision()),
            started: Instant::now(),
        })
    }
    pub fn interval(&self) -> Duration {
        self.interval
    }
    /// Change the interval (refused when zero).
    pub fn set_interval(&mut self, interval: Duration) -> Result<()> {
        if interval.is_zero() {
            return Err(Error::new("refused: the autosave interval must be positive"));
        }
        self.interval = interval;
        Ok(())
    }
    /// This document's recovery file.
    pub fn file(&self) -> &Path {
        &self.file
    }
    /// Save a recovery copy when the document changed since the last one and the interval
    /// has passed at `now`. Returns whether it saved.
    pub fn tick(&mut self, doc: &mut Document, now: Instant) -> Result<bool> {
        let since = self.last_save.unwrap_or(self.started);
        if now.saturating_duration_since(since) < self.interval || self.saved_revision == Some(doc.revision()) {
            return Ok(false);
        }
        self.save_now(doc)?;
        self.last_save = Some(now);
        Ok(true)
    }
    /// Write the recovery copy now (Undo history, dirty flag and path untouched).
    pub fn save_now(&mut self, doc: &mut Document) -> Result<()> {
        let mut tmp = self.file.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        doc.save_copy_narwhal(&tmp)?;
        let origin = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        std::fs::write(origin_file(&self.file), origin).map_err(|e| io("origin", e))?;
        std::fs::rename(&tmp, &self.file).map_err(|e| io("rename", e))?;
        self.saved_revision = Some(doc.revision());
        Ok(())
    }
    /// After the document was saved under a (new) path: recover into that path's file.
    pub fn document_saved(&mut self, doc: &Document) -> Result<()> {
        let dir = self.file.parent().map(Path::to_path_buf).unwrap_or_default();
        self.discard()?;
        self.file = recovery_file(&dir, doc.path());
        self.saved_revision = Some(doc.revision());
        Ok(())
    }
    /// A clean exit (or a closed document): the recovery file is deleted.
    pub fn finish(mut self) -> Result<()> {
        self.discard()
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

/// Recovery files a session left behind in `dir` (crashes), newest first.
pub fn pending_recoveries(dir: &Path) -> Result<Vec<Recovery>> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(io("recovery directory", e)),
    };
    for entry in entries {
        let file = entry.map_err(|e| io("recovery directory", e))?.path();
        if file.extension().and_then(|e| e.to_str()) != Some(RECOVERY_EXTENSION) {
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
