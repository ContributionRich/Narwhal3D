// SPDX-License-Identifier: GPL-3.0-or-later
//! Owned-document hydration service for loaded payloads (#1310).
//!
//! The native load payload executor (#685, `application_core::load_payload_executor`)
//! stages the requested file on a worker thread and hands back a verified stage file
//! under a lease. This module is its live consumer in the native host:
//!
//! `submit` -> `complete` (until READY) -> `take` (guard recheck) -> [`hydrate`]
//! (length + SHA-256 verified, then today's Open reader and recipe replay) -> commit
//! (the host's `App::commit_loaded`, revision guard rechecked) -> lease released.
//!
//! OURS policy: the guard is the host revision ([`Revision`]); any failure releases the
//! lease and leaves the host document untouched (hydration builds a separate document).

use narwhal_application_core::load_payload_executor as lpe;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The host state an Open was requested against. Commit is refused when it changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Revision {
    /// Bumped by every Open (`App::generation`).
    pub generation: u64,
    /// The authority document's revision (every commit/undo/redo), or 0 without one.
    pub document: u64,
    /// Host-side object count (covers edits made before an authority exists).
    pub objects: u64,
}

impl Revision {
    fn guard(self) -> lpe::LoadGuardV1 {
        lpe::LoadGuardV1 {
            model: 1,
            // The executor requires a non-zero context.
            context: self.generation.wrapping_add(1).max(1),
            serial: self.document,
            state: self.objects,
        }
    }
}

/// A payload hydrated into an owned document, not yet committed.
pub struct Hydrated {
    pub authority: crate::authority::Authority,
    pub shown: crate::document::Document,
    /// One line per object whose exact master could not be rebuilt (as today's Open).
    pub lost: Vec<String>,
    pub path: PathBuf,
    pub requested: Revision,
}

/// A submitted load: the executor token and job, plus what it was requested against.
pub struct Pending {
    executor: u64,
    stage: PathBuf,
    job: u64,
    path: PathBuf,
    requested: Revision,
}

fn status(what: &str, code: i32) -> String {
    let why = match code {
        lpe::STALE => "the document changed while the file was loading",
        lpe::CLOSED => "the loader was closed",
        lpe::INVALID => "invalid request",
        lpe::CAPACITY => "path too long",
        lpe::LIMIT => "too many loaders",
        _ => "loader failure",
    };
    format!("{what}: {why} (code {code})")
}

thread_local! {
    /// The stage directory of this thread's last Open (tests check it is left empty).
    pub static LAST_STAGE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// A fresh private stage directory for one Open; [`Pending::finish`] removes it.
pub fn stage_dir() -> Result<PathBuf, String> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("narwhal-load-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("stage directory: {e}"))?;
    LAST_STAGE.with(|s| *s.borrow_mut() = Some(dir.clone()));
    Ok(dir)
}

/// Submits `path` to a fresh executor and starts its worker.
pub fn submit(path: &Path, stage: &Path, requested: Revision) -> Result<Pending, String> {
    let s = path.to_string_lossy().into_owned().into_bytes();
    let d = stage.to_string_lossy().into_owned().into_bytes();
    let req = lpe::LoadPayloadSubmitV1 {
        abi_version: lpe::ABI_VERSION,
        record_size: lpe::SUBMIT_SIZE,
        executor_token: 0,
        guard: requested.guard(),
        flags: lpe::SUBMIT_FLAG_STRICT,
        reserved: 0,
        source_path: s.as_ptr(),
        source_path_len: s.len() as u64,
        stage_dir: d.as_ptr(),
        stage_dir_len: d.len() as u64,
    };
    let mut reply = lpe::LoadPayloadSubmitReplyV1::default();
    // SAFETY: the record and the borrowed byte ranges outlive the call.
    let code = unsafe { lpe::narwhal_load_payload_executor_submit_v1(&req, &mut reply) };
    if code != lpe::OK {
        return Err(status("Open", code));
    }
    Ok(Pending {
        executor: reply.executor_token,
        stage: stage.to_path_buf(),
        job: reply.job_token,
        path: path.to_path_buf(),
        requested,
    })
}

impl Pending {
    fn complete(&self, now: Revision) -> Result<u32, String> {
        let req = lpe::LoadPayloadCompleteV1 {
            abi_version: lpe::ABI_VERSION,
            record_size: lpe::COMPLETE_SIZE,
            executor_token: self.executor,
            guard: now.guard(),
            flags: 0,
            reserved: 0,
        };
        let mut reply = lpe::LoadPayloadCompleteReplyV1::default();
        // SAFETY: valid records.
        let code = unsafe { lpe::narwhal_load_payload_executor_complete_v1(&req, &mut reply) };
        if code != lpe::OK {
            return Err(status("Open", code));
        }
        Ok(reply.action)
    }

    /// Waits for the staged payload, takes it against the host's revision `now`, hydrates
    /// it and releases the lease. The executor is drained before returning, whatever
    /// happens, so no stage file is left behind.
    pub fn finish(self, now: Revision) -> Result<Hydrated, String> {
        let out = self.finish_inner(now);
        self.close();
        out
    }

    fn finish_inner(&self, now: Revision) -> Result<Hydrated, String> {
        let deadline = Instant::now() + Duration::from_secs(600);
        loop {
            match self.complete(now)? {
                lpe::ACTION_READY => break,
                lpe::ACTION_WAIT | lpe::ACTION_STARTED => {}
                lpe::ACTION_FAILED => {
                    return Err(format!("Open: cannot read {}", self.path.display()))
                }
                _ => {
                    return Err(status("Open", lpe::STALE));
                }
            }
            if Instant::now() > deadline {
                return Err(format!("Open: timed out reading {}", self.path.display()));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let req = lpe::LoadPayloadTakeV1 {
            abi_version: lpe::ABI_VERSION,
            record_size: lpe::TAKE_SIZE,
            executor_token: self.executor,
            job_token: self.job,
            guard: now.guard(),
        };
        let mut reply = lpe::LoadPayloadTakeReplyV1::default();
        let mut buf = vec![0u8; 4096];
        let mut required = 0u64;
        // SAFETY: valid records; `buf` holds `buf.len()` bytes and does not alias `reply`.
        let mut code = unsafe {
            lpe::narwhal_load_payload_executor_take_v1(
                &req,
                &mut reply,
                buf.as_mut_ptr(),
                buf.len() as u64,
                &mut required,
            )
        };
        if code == lpe::CAPACITY {
            buf = vec![0u8; required as usize];
            // SAFETY: as above, with the required capacity.
            code = unsafe {
                lpe::narwhal_load_payload_executor_take_v1(
                    &req,
                    &mut reply,
                    buf.as_mut_ptr(),
                    buf.len() as u64,
                    &mut required,
                )
            };
        }
        if code != lpe::OK {
            return Err(status("Open", code));
        }
        buf.truncate(required as usize);
        let stage = PathBuf::from(String::from_utf8_lossy(&buf).into_owned());
        let out = hydrate(
            &stage,
            &self.path,
            reply.byte_len,
            &reply.sha256,
            self.requested,
        );
        // The lease is released after hydration whether it succeeded or not.
        let _ = lpe::narwhal_load_payload_executor_cancel_v1(self.executor, reply.lease_token);
        out
    }

    fn close(&self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let mut r = lpe::LoadPayloadDrainReplyV1::default();
            // SAFETY: valid reply record.
            let code =
                unsafe { lpe::narwhal_load_payload_executor_drain_v1(self.executor, &mut r) };
            if code != lpe::BUSY || Instant::now() > deadline {
                // Only an empty directory is removed: a leftover stage file stays visible.
                let _ = std::fs::remove_dir(&self.stage);
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Hydrates a staged payload into an owned document: the stage bytes must match the
/// `take` reply (length and SHA-256) before the reader runs; the reader is today's Open
/// (openNURBS + recipe replay for `.3dm`, the container for `.narwhal`), and the result is
/// rehomed to `path`.
pub fn hydrate(
    stage: &Path,
    path: &Path,
    byte_len: u64,
    sha256: &[u8; 32],
    requested: Revision,
) -> Result<Hydrated, String> {
    let mut f = std::fs::File::open(stage).map_err(|e| format!("Open: staged copy: {e}"))?;
    let actual_len = f
        .metadata()
        .map_err(|e| format!("Open: staged copy: {e}"))?
        .len();
    if actual_len != byte_len {
        return Err(format!(
            "Open: staged copy of {} is {actual_len} bytes, expected {byte_len}",
            path.display()
        ));
    }
    let digest = narwhal_document_core::sha256::digest_reader(&mut f, byte_len)
        .map_err(|e| format!("Open: staged copy: {e}"))?;
    if &digest != sha256 {
        return Err(format!(
            "Open: staged copy of {} does not match its checksum",
            path.display()
        ));
    }
    drop(f);
    let (authority, shown, lost) = crate::authority::Authority::open_staged(stage, path)?;
    Ok(Hydrated {
        authority,
        shown,
        lost,
        path: path.to_path_buf(),
        requested,
    })
}
