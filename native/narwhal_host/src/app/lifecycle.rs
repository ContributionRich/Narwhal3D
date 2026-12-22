// SPDX-License-Identifier: GPL-3.0-or-later
//! Startup and shutdown jobs, and the non-blocking Open (#1136).
//!
//! Startup runs an ordered queue, one job at a time, from the event loop
//! ([`App::service_jobs`]): sweep stage directories crashed sessions left, then either
//! open the file given on the command line or offer the newest recovery file (today's
//! rule: the offer is made only when no file was given). A file job or an accepted
//! recovery goes through the native load payload executor (#685/#1310) and is polled,
//! not waited for, so the window keeps drawing; Esc cancels it (stage removed, document
//! untouched) and the queue moves on. Any typed command first settles a load in flight,
//! so command order is exactly that of a blocking Open.
//!
//! Shutdown ([`App::shutdown`]) runs in a fixed order: drop queued startup jobs, cancel
//! a load in flight (its stage is drained), write preferences, finish autosave (a write
//! in flight completes, then the recovery file is deleted: a clean exit, as today).
//!
//! OURS: the native host has no plug-in system, so no plug-in initialisation job exists.
//! The general host scheduling service (handles, main-thread dispatch) is #233, not this.

use super::{App, Changed};
use narwhal_host_document as hd;
use narwhal_host_document::autosave::{AutosaveSettings, Recovery};
use std::path::PathBuf;

/// One startup job, run in queue order.
#[derive(Clone, Debug)]
pub enum StartupJob {
    /// Remove load stage directories left by sessions that no longer run.
    SweepStages,
    /// Open the file given on the command line (through the load executor).
    Open(PathBuf),
    /// Offer the newest recovery file in the AutoSave folder.
    OfferRecovery(AutosaveSettings),
}

/// What a load in flight becomes when its payload is ready.
pub(super) enum LoadKind {
    Open,
    Recover(Recovery),
}

/// The ordered startup queue for a session: `file` is the command-line document.
pub fn startup_jobs(file: Option<PathBuf>, autosave: &AutosaveSettings) -> Vec<StartupJob> {
    let mut jobs = vec![StartupJob::SweepStages];
    jobs.push(match file {
        Some(f) => StartupJob::Open(f),
        None => StartupJob::OfferRecovery(autosave.clone()),
    });
    jobs
}

/// Removes `narwhal-load-<pid>-<n>` stage directories (and their stage files) under
/// `root` whose process is gone. Returns how many were removed. A directory whose
/// owner may still run (or whose liveness cannot be told) is left alone.
pub fn sweep_stages(root: &std::path::Path) -> usize {
    let Ok(rd) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(rest) = name.to_str().and_then(|s| s.strip_prefix("narwhal-load-")) else {
            continue;
        };
        let Some(pid) = rest.split('-').next().and_then(|p| p.parse::<u32>().ok()) else {
            continue;
        };
        if process_may_run(pid) {
            continue;
        }
        if e.file_type().is_ok_and(|t| t.is_dir()) && std::fs::remove_dir_all(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

fn process_may_run(pid: u32) -> bool {
    let proc_root = std::path::Path::new("/proc");
    if !proc_root.join("self").exists() {
        return true; // cannot tell: keep it
    }
    proc_root.join(pid.to_string()).exists()
}

impl App {
    /// Queues startup jobs; [`App::service_jobs`] runs them in order.
    pub fn queue_startup(&mut self, jobs: Vec<StartupJob>) {
        self.startup.extend(jobs);
    }

    /// Startup jobs still queued or a load still in flight.
    pub fn jobs_pending(&self) -> bool {
        !self.startup.is_empty() || self.loading.is_some()
    }

    /// A load is in flight.
    pub fn loading(&self) -> bool {
        self.loading.is_some()
    }

    /// The event loop's job turn: polls a load in flight (committing it when ready)
    /// and otherwise starts the next startup job. Never waits for a worker.
    pub fn service_jobs(&mut self) -> Changed {
        let mut c = Changed::default();
        loop {
            if let Some((pending, _)) = &self.loading {
                match pending.poll(self.load_revision()) {
                    Ok(false) => return c,
                    Ok(true) => {}
                    Err(_) => {} // finish reports the failure and drains the stage
                }
                c = merge(c, self.settle_load());
                continue;
            }
            let Some(job) = self.startup.pop_front() else {
                return c;
            };
            c = merge(c, self.run_startup_job(job));
        }
    }

    pub(super) fn run_startup_job(&mut self, job: StartupJob) -> Changed {
        match job {
            StartupJob::SweepStages => {
                sweep_stages(&std::env::temp_dir());
                Changed::default()
            }
            StartupJob::Open(path) => {
                if let Err(e) = self.begin_load(path, LoadKind::Open) {
                    self.hud.cmd.message(e);
                    self.sync();
                }
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
            StartupJob::OfferRecovery(settings) => {
                self.offer_recovery(&settings);
                Changed {
                    redraw: true,
                    ..Default::default()
                }
            }
        }
    }

    /// Submits a load to the executor. With `async_open` off (tests, scripts, headless
    /// runs) it is settled at once, exactly a blocking Open.
    pub(super) fn begin_load(&mut self, path: PathBuf, kind: LoadKind) -> Result<String, String> {
        if let Some((old, _)) = self.loading.take() {
            old.cancel();
        }
        let stage = crate::load_open::stage_dir()?;
        let pending = match crate::load_open::submit(&path, &stage, self.load_revision()) {
            Ok(p) => p,
            Err(e) => {
                let _ = std::fs::remove_dir(&stage);
                return Err(e);
            }
        };
        self.loading = Some((pending, kind));
        if !self.async_open {
            return self.finish_load();
        }
        // MEASURED today (parity pair open_fixture, console): its background Open prints
        // nothing until "Opened ..."; Esc still cancels the load in flight.
        let _ = path;
        Ok(String::new())
    }

    /// Waits for the load in flight (if any) and commits it, reporting on the command
    /// line. Called before any typed command, so commands run after the Open they follow.
    pub(super) fn settle_load(&mut self) -> Changed {
        if self.loading.is_none() {
            return Changed::default();
        }
        let msg = self.finish_load();
        match msg {
            Ok(m) | Err(m) if !m.is_empty() => self.hud.cmd.message(m),
            _ => {}
        }
        self.sync();
        Changed {
            redraw: true,
            geometry: true,
            upload: true,
        }
    }

    fn finish_load(&mut self) -> Result<String, String> {
        let Some((pending, kind)) = self.loading.take() else {
            return Ok(String::new());
        };
        let now = self.load_revision();
        match kind {
            LoadKind::Open => {
                let h = pending.finish(now)?;
                self.commit_loaded(h)
            }
            LoadKind::Recover(r) => {
                let requested = pending.requested();
                let doc = pending.finish_with(now, |stage| {
                    hd::Document::open_recovery_staged(&r, stage)
                        .map_err(|e| e.message().to_string())
                })?;
                if requested != self.load_revision() {
                    return Err("Recover: the document changed while the file was loading; \
                                nothing was opened"
                        .into());
                }
                self.commit_recovery(doc, &r)
            }
        }
    }

    /// Esc while a load is in flight: cancel it, remove its stage, keep the document.
    pub fn cancel_load(&mut self) -> bool {
        let Some((pending, kind)) = self.loading.take() else {
            return false;
        };
        let what = match kind {
            LoadKind::Open => format!("Open cancelled: {}", pending.path().display()),
            LoadKind::Recover(r) => format!("Recovery cancelled; file kept: {}", r.file.display()),
        };
        pending.cancel();
        self.hud.cmd.message(what);
        self.sync();
        true
    }

    /// A clean exit, in order: queued startup jobs dropped, a load in flight cancelled
    /// (stage drained), preferences written, autosave finished (recovery file deleted).
    /// Returns one line per step that failed; every step runs regardless.
    pub fn shutdown(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        self.startup.clear();
        if let Some((pending, _)) = self.loading.take() {
            pending.cancel();
        }
        if let Err(e) = self.save_prefs() {
            errors.push(format!("Preferences: {e}"));
        }
        if let Err(e) = self.autosave_finish() {
            errors.push(format!("AutoSave: {e}"));
        }
        errors
    }
}

fn merge(a: Changed, b: Changed) -> Changed {
    Changed {
        redraw: a.redraw || b.redraw,
        geometry: a.geometry || b.geometry,
        upload: a.upload || b.upload,
    }
}
