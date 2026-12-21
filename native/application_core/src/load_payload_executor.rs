// SPDX-License-Identifier: GPL-3.0-or-later
//! Native file-worker payload executor around the existing load-job ordering policy (#685).
//!
//! Ordering, newest-request replacement, cancellation and the commit guard stay in
//! `load_jobs::Registry`; every executor owns one private queue in its own instance of
//! that registry, so there is no second newest-request state machine here.
//!
//! This module adds (OURS policy):
//! * a real filesystem worker that copies the requested source file into a
//!   queue-owned stage file, checking a cancellation flag between bounded chunks,
//! * typed job/lease tokens drawn from one process-wide generation counter,
//! * payload disposal exactly once (stage file removed when a payload is discarded,
//!   fails, is cancelled, or its executor closes),
//! * close-and-drain: closing rejects new work, cancels pending/active jobs and
//!   returns `BUSY` while a worker is still running or a host lease is outstanding.
//!
//! Live document hydration and commit are NOT implemented here: `take` hands the host
//! a verified stage file (path, length, SHA-256) under a lease. Hydrating that file into
//! the live document needs the owned-document hydration service, which does not exist
//! yet; no Python callback stands in for it.

use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use crate::load_jobs::{Guard, Registry as LoadJobs, Request};

pub const ABI_VERSION: u32 = 1;

pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const INVALID: i32 = 3;
pub const CAPACITY: i32 = 4;
pub const LIMIT: i32 = 5;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
pub const CLOSED: i32 = 13;
pub const STALE: i32 = 14;
pub const BUSY: i32 = 15;

pub const ACTION_IDLE: u32 = 0;
pub const ACTION_WAIT: u32 = 1;
pub const ACTION_STARTED: u32 = 2;
pub const ACTION_READY: u32 = 3;
pub const ACTION_DISCARDED: u32 = 4;
pub const ACTION_FAILED: u32 = 5;

pub const SUBMIT_FLAG_STRICT: u32 = 1;
pub const COMPLETE_FLAG_PAUSED: u32 = 1;

// OURS: bounded admission.
const MAX_EXECUTORS: usize = 64;
const MAX_PATH_BYTES: usize = 8192;
const COPY_CHUNK: usize = 64 * 1024;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadGuardV1 {
    pub model: u64,
    pub context: u64,
    pub serial: u64,
    pub state: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LoadPayloadSubmitV1 {
    pub abi_version: u32,
    pub record_size: u32,
    /// 0 creates a new executor; its token is returned in the reply.
    pub executor_token: u64,
    pub guard: LoadGuardV1,
    pub flags: u32,
    pub reserved: u32,
    pub source_path: *const u8,
    pub source_path_len: u64,
    pub stage_dir: *const u8,
    pub stage_dir_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadPayloadSubmitReplyV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub executor_token: u64,
    pub job_token: u64,
    pub replaced_job_token: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadPayloadCompleteV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub executor_token: u64,
    pub guard: LoadGuardV1,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadPayloadCompleteReplyV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub action: u32,
    pub reserved: u32,
    pub job_token: u64,
    pub live_payloads: u64,
    pub disposed_payloads: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadPayloadTakeV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub executor_token: u64,
    pub job_token: u64,
    pub guard: LoadGuardV1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadPayloadTakeReplyV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub lease_token: u64,
    pub byte_len: u64,
    pub sha256: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LoadPayloadDrainReplyV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub live_payloads: u64,
    pub outstanding_leases: u64,
    pub running_workers: u64,
    pub disposed_payloads: u64,
}

// SAFETY: plain C data; pointers are borrowed only during the synchronous call.
unsafe impl Send for LoadPayloadSubmitV1 {}
unsafe impl Sync for LoadPayloadSubmitV1 {}

pub const SUBMIT_SIZE: u32 = 88;
pub const SUBMIT_REPLY_SIZE: u32 = 32;
pub const COMPLETE_SIZE: u32 = 56;
pub const COMPLETE_REPLY_SIZE: u32 = 40;
pub const TAKE_SIZE: u32 = 56;
pub const TAKE_REPLY_SIZE: u32 = 56;
pub const DRAIN_REPLY_SIZE: u32 = 40;
const _: () = assert!(std::mem::size_of::<LoadPayloadSubmitV1>() == SUBMIT_SIZE as usize);
const _: () =
    assert!(std::mem::size_of::<LoadPayloadSubmitReplyV1>() == SUBMIT_REPLY_SIZE as usize);
const _: () = assert!(std::mem::size_of::<LoadPayloadCompleteV1>() == COMPLETE_SIZE as usize);
const _: () =
    assert!(std::mem::size_of::<LoadPayloadCompleteReplyV1>() == COMPLETE_REPLY_SIZE as usize);
const _: () = assert!(std::mem::size_of::<LoadPayloadTakeV1>() == TAKE_SIZE as usize);
const _: () = assert!(std::mem::size_of::<LoadPayloadTakeReplyV1>() == TAKE_REPLY_SIZE as usize);
const _: () = assert!(std::mem::size_of::<LoadPayloadDrainReplyV1>() == DRAIN_REPLY_SIZE as usize);

#[derive(PartialEq, Eq)]
enum PayloadState {
    Staging,
    Staged,
    Ready,
}

struct Payload {
    state: PayloadState,
    stage: PathBuf,
    byte_len: u64,
    sha256: [u8; 32],
    cancel: Arc<AtomicBool>,
}

struct JobSpec {
    source: PathBuf,
    stage_dir: PathBuf,
}

struct Lease {
    stage: PathBuf,
}

struct Executor {
    jobs: LoadJobs,
    queue: u64,
    specs: BTreeMap<u64, JobSpec>,
    payloads: BTreeMap<u64, Payload>,
    leases: BTreeMap<u64, Lease>,
    workers: Vec<JoinHandle<()>>,
    running: u64,
    disposed: u64,
    closed: bool,
}

impl Executor {
    fn live(&self) -> u64 {
        (self.payloads.len() + self.leases.len()) as u64
    }
    /// Removes a payload record and its stage file. Exactly once per job.
    fn dispose(&mut self, job: u64) {
        if let Some(payload) = self.payloads.remove(&job) {
            payload.cancel.store(true, Ordering::SeqCst);
            if payload.state != PayloadState::Staging {
                let _ = fs::remove_file(&payload.stage);
            }
            self.disposed += 1;
        }
        self.specs.remove(&job);
    }
}

struct Global {
    next_executor: u64,
    next_token: u64,
    executors: HashMap<u64, Arc<Mutex<Executor>>>,
}

static GLOBAL: OnceLock<Mutex<Global>> = OnceLock::new();

fn global() -> Result<std::sync::MutexGuard<'static, Global>, i32> {
    GLOBAL
        .get_or_init(|| {
            Mutex::new(Global {
                next_executor: 0,
                next_token: 1 << 32,
                executors: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

fn next_token() -> Result<u64, i32> {
    let mut g = global()?;
    g.next_token = g.next_token.checked_add(1).ok_or(LIMIT)?;
    Ok(g.next_token)
}

fn executor(token: u64) -> Result<Arc<Mutex<Executor>>, i32> {
    global()?.executors.get(&token).cloned().ok_or(ABSENT)
}

fn guard_of(g: &LoadGuardV1) -> Guard {
    Guard {
        model: g.model,
        context: g.context,
        serial: g.serial,
        state: g.state,
        generation: None,
        path: None,
    }
}

fn contain(f: impl FnOnce() -> i32) -> i32 {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(PANIC)
}

unsafe fn borrowed_path(ptr: *const u8, len: u64) -> Result<PathBuf, i32> {
    let len = usize::try_from(len).map_err(|_| LIMIT)?;
    if len == 0 || ptr.is_null() {
        return Err(INVALID);
    }
    if len > MAX_PATH_BYTES {
        return Err(LIMIT);
    }
    // SAFETY: caller guarantees `len` readable bytes for the duration of the call.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    if text.contains('\0') {
        return Err(INVALID);
    }
    Ok(PathBuf::from(text))
}

fn stage_path(dir: &Path, executor: u64, job: u64) -> PathBuf {
    dir.join(format!("narwhal-load-{executor:x}-{job:x}.stage"))
}

/// Real file work: stream `source` into `stage`, honouring `cancel` between chunks.
fn copy_to_stage(source: &Path, stage: &Path, cancel: &AtomicBool) -> Option<(u64, [u8; 32])> {
    let run = || -> std::io::Result<Option<(u64, [u8; 32])>> {
        let mut input = fs::File::open(source)?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(stage)?;
        let mut hasher = Sha256::new();
        let mut total = 0u64;
        let mut buf = vec![0u8; COPY_CHUNK];
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Ok(None);
            }
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            total += n as u64;
        }
        output.sync_all()?;
        if cancel.load(Ordering::SeqCst) {
            return Ok(None);
        }
        Ok(Some((total, hasher.finalize().into())))
    };
    match run() {
        Ok(Some(done)) => Some(done),
        _ => {
            let _ = fs::remove_file(stage);
            None
        }
    }
}

fn worker_finished(exec: &Arc<Mutex<Executor>>, job: u64, result: Option<(u64, [u8; 32])>) {
    let Ok(mut e) = exec.lock() else { return };
    e.running = e.running.saturating_sub(1);
    let success = result.is_some();
    if let Some(payload) = e.payloads.get_mut(&job) {
        match result {
            Some((len, digest)) => {
                payload.state = PayloadState::Staged;
                payload.byte_len = len;
                payload.sha256 = digest;
            }
            None => payload.state = PayloadState::Staged,
        }
    }
    let queue = e.queue;
    let closed = e.closed;
    let reply = e.jobs.execute(Request::Complete {
        queue,
        job,
        success,
    });
    // A completion that arrives after close (or for a job the queue no longer knows)
    // never retains its payload.
    if closed || reply.is_err() {
        e.dispose(job);
    }
}

fn start_worker(
    exec: &Arc<Mutex<Executor>>,
    e: &mut Executor,
    executor_token: u64,
    job: u64,
) -> bool {
    let Some(spec) = e.specs.get(&job) else {
        return false;
    };
    let stage = stage_path(&spec.stage_dir, executor_token, job);
    let source = spec.source.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    e.payloads.insert(
        job,
        Payload {
            state: PayloadState::Staging,
            stage: stage.clone(),
            byte_len: 0,
            sha256: [0; 32],
            cancel: cancel.clone(),
        },
    );
    e.running += 1;
    let exec = exec.clone();
    let handle = thread::Builder::new()
        .name("narwhal-load-payload".into())
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(|| copy_to_stage(&source, &stage, &cancel)))
                .ok()
                .flatten();
            worker_finished(&exec, job, result);
        });
    match handle {
        Ok(h) => {
            e.workers.push(h);
            true
        }
        Err(_) => {
            e.running -= 1;
            e.payloads.remove(&job);
            false
        }
    }
}

/// One ordering step through `load_jobs`. Returns (action, job).
fn step(
    exec: &Arc<Mutex<Executor>>,
    e: &mut Executor,
    executor_token: u64,
    guard: &LoadGuardV1,
    paused: bool,
) -> Result<(u32, u64), i32> {
    let queue = e.queue;
    let reply = e
        .jobs
        .execute(Request::Tick {
            queue,
            guard: guard_of(guard),
            paused,
        })
        .map_err(|_| INVALID)?;
    let job = reply.job.unwrap_or(0);
    let action = match reply.action {
        "start" => {
            if start_worker(exec, e, executor_token, job) {
                ACTION_STARTED
            } else {
                let _ = e.jobs.execute(Request::Complete {
                    queue,
                    job,
                    success: false,
                });
                ACTION_FAILED
            }
        }
        "wait" => {
            if e.payloads
                .get(&job)
                .is_some_and(|p| p.state == PayloadState::Ready)
            {
                ACTION_READY
            } else {
                ACTION_WAIT
            }
        }
        "hydrate" => {
            if let Some(p) = e.payloads.get_mut(&job) {
                p.state = PayloadState::Ready;
            }
            ACTION_READY
        }
        "cancel" => {
            e.dispose(job);
            ACTION_DISCARDED
        }
        "error" => {
            e.dispose(job);
            ACTION_FAILED
        }
        "idle" => ACTION_IDLE,
        _ => return Err(INVALID),
    };
    Ok((action, job))
}

fn header_ok(version: u32, size: u32, expected: u32) -> bool {
    version == ABI_VERSION && size == expected
}

/// Submit a load request. `executor_token == 0` creates a new executor.
///
/// # Safety
/// `request` and `reply` must be valid for their record sizes; path spans must be
/// readable for their lengths during this call. Nothing borrowed is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_load_payload_executor_submit_v1(
    request: *const LoadPayloadSubmitV1,
    reply: *mut LoadPayloadSubmitReplyV1,
) -> i32 {
    contain(|| {
        if request.is_null() || reply.is_null() {
            return INVALID;
        }
        // SAFETY: non-null and caller-sized as documented.
        let r = unsafe { *request };
        if !header_ok(r.abi_version, r.record_size, SUBMIT_SIZE)
            || r.flags & !SUBMIT_FLAG_STRICT != 0
        {
            return INVALID;
        }
        // SAFETY: spans borrowed for this call only.
        let source = match unsafe { borrowed_path(r.source_path, r.source_path_len) } {
            Ok(p) => p,
            Err(c) => return c,
        };
        let stage_dir = match unsafe { borrowed_path(r.stage_dir, r.stage_dir_len) } {
            Ok(p) => p,
            Err(c) => return c,
        };
        if !stage_dir.is_dir() || r.guard.model == 0 || r.guard.context == 0 {
            return INVALID;
        }
        let token = if r.executor_token == 0 {
            let mut g = match global() {
                Ok(g) => g,
                Err(c) => return c,
            };
            if g.executors.len() >= MAX_EXECUTORS {
                return LIMIT;
            }
            let mut jobs = LoadJobs::default();
            let Ok(created) = jobs.execute(Request::Create) else {
                return LIMIT;
            };
            g.next_executor += 1;
            let token = g.next_executor;
            g.executors.insert(
                token,
                Arc::new(Mutex::new(Executor {
                    jobs,
                    queue: created.queue,
                    specs: BTreeMap::new(),
                    payloads: BTreeMap::new(),
                    leases: BTreeMap::new(),
                    workers: Vec::new(),
                    running: 0,
                    disposed: 0,
                    closed: false,
                })),
            );
            token
        } else {
            r.executor_token
        };
        let exec = match executor(token) {
            Ok(e) => e,
            Err(c) => return c,
        };
        let Ok(mut e) = exec.lock() else {
            return POISONED;
        };
        if e.closed {
            return CLOSED;
        }
        let queue = e.queue;
        let Ok(queued) = e.jobs.execute(Request::Enqueue {
            queue,
            guard: guard_of(&r.guard),
            strict: r.flags & SUBMIT_FLAG_STRICT != 0,
        }) else {
            return INVALID;
        };
        let job = queued.job.unwrap_or(0);
        e.specs.insert(job, JobSpec { source, stage_dir });
        if let Some(old) = queued.replaced {
            e.specs.remove(&old);
        }
        // Newer work supersedes a running copy: stop it early.
        for (id, p) in e.payloads.iter() {
            if *id != job {
                p.cancel.store(true, Ordering::SeqCst);
            }
        }
        // SAFETY: non-null reply checked above.
        unsafe {
            *reply = LoadPayloadSubmitReplyV1 {
                abi_version: ABI_VERSION,
                record_size: SUBMIT_REPLY_SIZE,
                executor_token: token,
                job_token: job,
                replaced_job_token: queued.replaced.unwrap_or(0),
            };
        }
        OK
    })
}

/// Advance one ordering step against the host's current document guard.
///
/// # Safety
/// `request`/`reply` must be valid for their record sizes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_load_payload_executor_complete_v1(
    request: *const LoadPayloadCompleteV1,
    reply: *mut LoadPayloadCompleteReplyV1,
) -> i32 {
    contain(|| {
        if request.is_null() || reply.is_null() {
            return INVALID;
        }
        // SAFETY: non-null, caller-sized.
        let r = unsafe { *request };
        if !header_ok(r.abi_version, r.record_size, COMPLETE_SIZE)
            || r.flags & !COMPLETE_FLAG_PAUSED != 0
        {
            return INVALID;
        }
        let exec = match executor(r.executor_token) {
            Ok(e) => e,
            Err(c) => return c,
        };
        let Ok(mut e) = exec.lock() else {
            return POISONED;
        };
        if e.closed {
            return CLOSED;
        }
        let (action, job) = match step(
            &exec,
            &mut e,
            r.executor_token,
            &r.guard,
            r.flags & COMPLETE_FLAG_PAUSED != 0,
        ) {
            Ok(v) => v,
            Err(c) => return c,
        };
        // SAFETY: non-null reply.
        unsafe {
            *reply = LoadPayloadCompleteReplyV1 {
                abi_version: ABI_VERSION,
                record_size: COMPLETE_REPLY_SIZE,
                action,
                reserved: 0,
                job_token: job,
                live_payloads: e.live(),
                disposed_payloads: e.disposed,
            };
        }
        OK
    })
}

/// Take a READY payload under a lease. Rechecks the guard; a changed document
/// discards the payload and returns `STALE`. The stage path is written to
/// `path_out` only when `path_capacity` suffices; `path_required` always receives
/// the needed length. On `CAPACITY` nothing else is written and no state changes.
///
/// # Safety
/// Pointers must be valid for their record sizes / declared capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_load_payload_executor_take_v1(
    request: *const LoadPayloadTakeV1,
    reply: *mut LoadPayloadTakeReplyV1,
    path_out: *mut u8,
    path_capacity: u64,
    path_required: *mut u64,
) -> i32 {
    contain(|| {
        if request.is_null() || reply.is_null() || path_required.is_null() {
            return INVALID;
        }
        if path_out.is_null() && path_capacity != 0 {
            return INVALID;
        }
        // SAFETY: non-null, caller-sized.
        let r = unsafe { *request };
        if !header_ok(r.abi_version, r.record_size, TAKE_SIZE) {
            return INVALID;
        }
        let exec = match executor(r.executor_token) {
            Ok(e) => e,
            Err(c) => return c,
        };
        let Ok(mut e) = exec.lock() else {
            return POISONED;
        };
        if e.closed {
            return CLOSED;
        }
        let Some(payload) = e.payloads.get(&r.job_token) else {
            return STALE;
        };
        if payload.state != PayloadState::Ready {
            return STALE;
        }
        let path_bytes = payload.stage.to_string_lossy().into_owned().into_bytes();
        // SAFETY: non-null.
        unsafe { *path_required = path_bytes.len() as u64 };
        if (path_bytes.len() as u64) > path_capacity {
            return CAPACITY;
        }
        let out = path_out as usize;
        let out_end = out.saturating_add(path_bytes.len());
        let rep = reply as usize;
        if !path_bytes.is_empty() && out < rep + TAKE_REPLY_SIZE as usize && rep < out_end {
            return INVALID;
        }
        let lease = match next_token() {
            Ok(t) => t,
            Err(c) => return c,
        };
        let queue = e.queue;
        if e.jobs
            .execute(Request::Hydrated {
                queue,
                job: r.job_token,
                success: true,
            })
            .is_err()
        {
            return STALE;
        }
        let committed = matches!(
            e.jobs.execute(Request::Tick {
                queue,
                guard: guard_of(&r.guard),
                paused: false,
            }),
            Ok(ref t) if t.action == "commit" && t.job == Some(r.job_token)
        );
        if !committed {
            e.dispose(r.job_token);
            return STALE;
        }
        let payload = e
            .payloads
            .remove(&r.job_token)
            .expect("ready payload present");
        e.specs.remove(&r.job_token);
        e.leases.insert(
            lease,
            Lease {
                stage: payload.stage.clone(),
            },
        );
        // SAFETY: capacity and aliasing checked above.
        unsafe {
            std::ptr::copy_nonoverlapping(path_bytes.as_ptr(), path_out, path_bytes.len());
            *reply = LoadPayloadTakeReplyV1 {
                abi_version: ABI_VERSION,
                record_size: TAKE_REPLY_SIZE,
                lease_token: lease,
                byte_len: payload.byte_len,
                sha256: payload.sha256,
            };
        }
        OK
    })
}

/// Cancel a pending/active job token, or release a lease token (its stage file is
/// removed). Unknown or already-released tokens return `STALE`.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_load_payload_executor_cancel_v1(executor_token: u64, token: u64) -> i32 {
    contain(|| {
        let exec = match executor(executor_token) {
            Ok(e) => e,
            Err(c) => return c,
        };
        let Ok(mut e) = exec.lock() else {
            return POISONED;
        };
        if let Some(lease) = e.leases.remove(&token) {
            let _ = fs::remove_file(&lease.stage);
            e.disposed += 1;
            return OK;
        }
        if e.closed {
            return STALE;
        }
        if !e.specs.contains_key(&token) {
            return STALE;
        }
        // load_jobs `Cancel` semantics (today's app): drop the pending request and
        // cancel the active one; the worker stops at its next chunk.
        let queue = e.queue;
        if let Ok(r) = e.jobs.execute(Request::Cancel { queue })
            && let Some(old) = r.replaced
        {
            e.specs.remove(&old);
        }
        for p in e.payloads.values() {
            p.cancel.store(true, Ordering::SeqCst);
        }
        OK
    })
}

/// Close the executor and drain it. `BUSY` = a worker is still running or a lease is
/// outstanding: keep the token and call again. `OK` = everything disposed and freed.
///
/// # Safety
/// `reply` must be valid for `LoadPayloadDrainReplyV1` or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_load_payload_executor_drain_v1(
    executor_token: u64,
    reply: *mut LoadPayloadDrainReplyV1,
) -> i32 {
    contain(|| {
        let exec = match executor(executor_token) {
            Ok(e) => e,
            Err(c) => return c,
        };
        let (status, workers) = {
            let Ok(mut e) = exec.lock() else {
                return POISONED;
            };
            if !e.closed {
                e.closed = true;
                let queue = e.queue;
                let _ = e.jobs.execute(Request::Close { queue });
                let e = &mut *e;
                e.specs.retain(|job, _| e.payloads.contains_key(job));
                // Payloads not still staging are disposed now; a running worker
                // disposes its own payload when it observes the close.
                let idle: Vec<u64> = e
                    .payloads
                    .iter()
                    .filter(|(_, p)| p.state != PayloadState::Staging)
                    .map(|(j, _)| *j)
                    .collect();
                for job in idle {
                    e.dispose(job);
                }
            }
            for p in e.payloads.values() {
                p.cancel.store(true, Ordering::SeqCst);
            }
            if !reply.is_null() {
                // SAFETY: caller-sized reply.
                unsafe {
                    *reply = LoadPayloadDrainReplyV1 {
                        abi_version: ABI_VERSION,
                        record_size: DRAIN_REPLY_SIZE,
                        live_payloads: e.live(),
                        outstanding_leases: e.leases.len() as u64,
                        running_workers: e.running,
                        disposed_payloads: e.disposed,
                    };
                }
            }
            if e.running > 0 || !e.leases.is_empty() {
                return BUSY;
            }
            if !e.payloads.is_empty() {
                return BUSY;
            }
            (OK, std::mem::take(&mut e.workers))
        };
        for w in workers {
            let _ = w.join();
        }
        if let Ok(mut g) = global() {
            g.executors.remove(&executor_token);
        }
        status
    })
}
