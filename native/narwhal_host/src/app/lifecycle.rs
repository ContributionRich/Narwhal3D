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
//! Shutdown ([`App::shutdown`], the one exit routine, #233) runs in a fixed order: finish a
//! running Save, drop queued startup jobs, cancel work in flight with a bounded wait (a
//! load, exact job, Library insert, AI turn), write preferences, finish autosave (a write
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

/// An Open being hydrated off the event-loop thread: the worker's result and the file.
/// Dropping it (Esc, shutdown, another Open) discards the result when it arrives.
///
/// Thread safety (why no kernel lock is needed): the worker owns everything it builds
/// until the hand-off through the channel, so the event loop makes no kernel call on
/// those objects before then. geometry_core is byte-in/byte-out -- every call decodes
/// its own OCCT shapes and no shape handle outlives a call or crosses threads; its
/// result caches hold bytes behind mutexes, keyed by the full input. openNURBS runs
/// behind host_document's one process lock; supervised replays are separate processes.
/// `main_thread_kernel_work_during_a_heavy_open_is_unchanged` holds this.
pub(crate) struct Hydrating {
    result: std::sync::mpsc::Receiver<HydrateResult>,
    path: PathBuf,
}

type HydrateResult = Result<(crate::load_open::Hydrated, crate::PreparedDisplay), String>;

impl Hydrating {
    /// Starts reading the staged payload of `pending` (already READY) on a worker, and
    /// building its display for the views of `window` there too.
    fn start(
        pending: crate::load_open::Pending,
        now: crate::load_open::Revision,
        window: crate::Scene,
    ) -> Self {
        let path = pending.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("narwhal-open".into())
            .spawn(move || {
                let r = pending.finish(now).map(|h| {
                    let cameras = window.opened_cameras(h.authority.doc.viewport_layout());
                    let display = crate::Scene::prepare_display(&h.shown, &cameras);
                    (h, display)
                });
                let _ = tx.send(r);
            });
        if let Err(e) = spawned {
            eprintln!("[narwhal-host] open worker: {e}");
        }
        Self { result: rx, path }
    }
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

/// Whether process `pid` runs. An answer other than "no such process" keeps the directory:
/// a process of another user cannot be opened, but it runs.
#[cfg(windows)]
fn process_may_run(pid: u32) -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    const WAIT_OBJECT_0: u32 = 0;
    // SAFETY: the handle is checked, used only here and closed once.
    unsafe {
        let process = OpenProcess(SYNCHRONIZE, 0, pid);
        if process.is_null() {
            let error = std::io::Error::last_os_error().raw_os_error();
            return error != Some(ERROR_INVALID_PARAMETER);
        }
        // An exited process keeps its id while anyone holds a handle to it.
        let exited = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
        CloseHandle(process);
        !exited
    }
}

#[cfg(not(windows))]
// One `return` per platform block: only one of them is compiled.
#[allow(clippy::needless_return)]
fn process_may_run(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        let proc_root = std::path::Path::new("/proc");
        if !proc_root.join("self").exists() {
            return true; // cannot tell: keep it
        }
        return proc_root.join(pid.to_string()).exists();
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        // macOS and other Unix have no /proc; test whether the process exists
        // without signalling it. EPERM means it exists (owned by another user).
        // A pid outside pid_t's range cannot name a live process.
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        if pid <= 0 {
            return true;
        }
        // SAFETY: kill with signal 0 only probes process existence.
        let rc = unsafe { libc::kill(pid, 0) };
        rc == 0 || std::io::Error::last_os_error().kind() == std::io::ErrorKind::PermissionDenied
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true // cannot tell: keep it
    }
}

#[cfg(all(test, unix))]
mod unix_process_probe_tests {
    use super::process_may_run;

    #[test]
    fn current_pid_is_live_and_out_of_range_pid_is_dead() {
        let own = std::process::id();
        assert!(process_may_run(own), "own process must be reported live");
        // u32::MAX exceeds pid_t's signed range on every Unix (Linux /proc
        // has no such entry; macOS kill(pid,0) cannot name it), so it is a
        // known-dead pid on Linux and non-Linux Unix alike.
        assert!(!process_may_run(u32::MAX), "impossible pid must be dead");
    }
}

impl App {
    /// Queues startup jobs; [`App::service_jobs`] runs them in order.
    pub fn queue_startup(&mut self, jobs: Vec<StartupJob>) {
        self.startup.extend(jobs);
    }

    /// Startup jobs still queued or a load still in flight.
    pub fn jobs_pending(&self) -> bool {
        !self.startup.is_empty() || self.loading()
    }

    /// A load is in flight.
    pub fn loading(&self) -> bool {
        self.loading.is_some() || self.hydrating.is_some()
    }

    /// The event loop's job turn: polls a load in flight (committing it when ready)
    /// and otherwise starts the next startup job. Never waits for a worker.
    pub fn service_jobs(&mut self) -> Changed {
        if self.closed {
            return Changed::default();
        }
        let mut c = Changed::default();
        loop {
            if let Some(h) = &self.hydrating {
                match h.result.try_recv() {
                    Err(std::sync::mpsc::TryRecvError::Empty) => return c,
                    r => {
                        let r = r.unwrap_or_else(|_| Err("Open: the reader stopped".into()));
                        self.hydrating = None;
                        let m = r.and_then(|(h, d)| self.commit_loaded_with(h, Some(d)));
                        c = merge(c, self.report_load(m));
                        continue;
                    }
                }
            }
            if let Some((pending, kind)) = &self.loading {
                match pending.poll(self.load_revision()) {
                    Ok(false) => return c,
                    // Staged: an Open reads it (openNURBS + OCCT rebuild) on a worker so
                    // the window keeps drawing; a recovery file is read here.
                    Ok(true) if matches!(kind, LoadKind::Open) => {
                        let (pending, _) = self.loading.take().expect("matched above");
                        let window = self.scene.empty_window();
                        self.hydrating =
                            Some(Hydrating::start(pending, self.load_revision(), window));
                        continue;
                    }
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
        self.hydrating = None;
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
        if let Some(h) = self.hydrating.take() {
            let r = h
                .result
                .recv()
                .unwrap_or_else(|_| Err("Open: the reader stopped".into()));
            let m = r.and_then(|(h, d)| self.commit_loaded_with(h, Some(d)));
            let c = self.report_load(m);
            if self.loading.is_none() {
                return c;
            }
        }
        if self.loading.is_none() {
            return Changed::default();
        }
        let msg = self.finish_load();
        self.report_load(msg)
    }

    /// Shows a finished load's outcome on the command line.
    fn report_load(&mut self, msg: Result<String, String>) -> Changed {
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
        if let Some(h) = self.hydrating.take() {
            // The reader cannot be interrupted inside the kernel: its result is dropped
            // when it arrives (the worker drains the stage itself).
            self.hud
                .cmd
                .message(format!("Open cancelled: {}", h.path.display()));
            self.sync();
            return true;
        }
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

    /// The one exit routine (window close and every other exit, #233), in order: a
    /// running Save finishes, queued startup jobs are dropped, work in flight (a load,
    /// an exact job, Library inserts, an AI turn or model discovery) is cancelled and its
    /// late result dropped, preferences are written, autosave finishes (recovery file
    /// deleted). A cancelled worker is waited for at most [`App::shutdown_wait`] in all,
    /// so exit never hangs on one. Returns one line per step that failed; every step
    /// runs regardless. After it, no job is started or committed; a second call does
    /// nothing.
    pub fn shutdown(&mut self) -> Vec<String> {
        if self.closed {
            return Vec::new(); // already ran (approved close, then loop end)
        }
        let mut errors = Vec::new();
        self.drain_save();
        self.closed = true;
        let deadline = std::time::Instant::now() + self.shutdown_wait;
        self.startup.clear();
        if let Some(h) = self.hydrating.take() {
            // Give the reader a bounded chance to finish (it drains its own stage); its
            // result is dropped either way. A stage left behind is swept next start.
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let _ = h.result.recv_timeout(left);
        }
        if let Some((pending, _)) = self.loading.take() {
            // Draining the executor may wait: do it on a thread, waited for up to the
            // deadline.
            let (tx, rx) = std::sync::mpsc::channel();
            let spawned = std::thread::Builder::new()
                .name("narwhal-cancel".into())
                .spawn(move || {
                    pending.cancel();
                    let _ = tx.send(());
                });
            if spawned.is_ok() {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                let _ = rx.recv_timeout(left);
            }
        }
        self.exact_job = None;
        self.library_jobs.clear();
        self.ai_discovery = None;
        if let Some(a) = self.assistant.as_mut() {
            if a.busy() {
                let _ = a.cancel();
            }
        }
        if let Err(e) = self.save_prefs() {
            errors.push(format!("Preferences: {e}"));
        }
        if let Err(e) = self.autosave_finish() {
            errors.push(format!("AutoSave: {e}"));
        }
        errors
    }

    /// [`App::shutdown`] ran.
    pub fn is_shut_down(&self) -> bool {
        self.closed
    }
}

/// The default bound on waiting for cancelled workers at exit.
pub const SHUTDOWN_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

#[cfg(test)]
impl Hydrating {
    /// A load in flight whose reader answers on `result` (tests).
    pub(crate) fn for_test(
        result: std::sync::mpsc::Receiver<HydrateResult>,
        path: PathBuf,
    ) -> Self {
        Self { result, path }
    }
}

#[cfg(test)]
impl App {
    pub(crate) fn set_hydrating_for_test(&mut self, h: Hydrating) {
        self.hydrating = Some(h);
    }
}

#[cfg(test)]
pub(crate) type TestHydrateResult = HydrateResult;

fn merge(a: Changed, b: Changed) -> Changed {
    Changed {
        redraw: a.redraw || b.redraw,
        geometry: a.geometry || b.geometry,
        upload: a.upload || b.upload,
    }
}
