// SPDX-License-Identifier: GPL-3.0-or-later
//! #685 load payload executor: drives the exported C ABI the way a native host would.
use narwhal_application_core::load_payload_executor::*;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const FIXTURE: &str = "../host_document/tests/fixtures/dxf_export/curves.3dm";
// Fixture literals: the openNURBS file header and the file's size on disk.
const FIXTURE_MAGIC: &[u8] = b"3D Geometry File Format ";
const FIXTURE_LEN: u64 = 22436;

const GUARD: LoadGuardV1 = LoadGuardV1 {
    model: 11,
    context: 22,
    serial: 33,
    state: 44,
};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nw-lpe-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn stage_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "stage"))
        .collect()
}

fn fifo(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    path
}

/// Unblocks a worker reading `path` by writing `data` and closing the pipe.
fn feed(path: &Path, data: &[u8]) {
    let mut f = fs::OpenOptions::new().write(true).open(path).unwrap();
    let _ = f.write_all(data);
}

fn submit_raw(
    exec: u64,
    source: &Path,
    stage: &Path,
    flags: u32,
) -> (i32, LoadPayloadSubmitReplyV1) {
    let s = source.to_str().unwrap().as_bytes();
    let d = stage.to_str().unwrap().as_bytes();
    let req = LoadPayloadSubmitV1 {
        abi_version: ABI_VERSION,
        record_size: SUBMIT_SIZE,
        executor_token: exec,
        guard: GUARD,
        flags,
        reserved: 0,
        source_path: s.as_ptr(),
        source_path_len: s.len() as u64,
        stage_dir: d.as_ptr(),
        stage_dir_len: d.len() as u64,
    };
    let mut reply = LoadPayloadSubmitReplyV1::default();
    let status = unsafe { narwhal_load_payload_executor_submit_v1(&req, &mut reply) };
    (status, reply)
}

fn submit(exec: u64, source: &Path, stage: &Path) -> LoadPayloadSubmitReplyV1 {
    let (status, reply) = submit_raw(exec, source, stage, SUBMIT_FLAG_STRICT);
    assert_eq!(status, OK);
    reply
}

fn complete(exec: u64, guard: LoadGuardV1) -> (i32, LoadPayloadCompleteReplyV1) {
    let req = LoadPayloadCompleteV1 {
        abi_version: ABI_VERSION,
        record_size: COMPLETE_SIZE,
        executor_token: exec,
        guard,
        flags: 0,
        reserved: 0,
    };
    let mut reply = LoadPayloadCompleteReplyV1::default();
    let status = unsafe { narwhal_load_payload_executor_complete_v1(&req, &mut reply) };
    (status, reply)
}

/// Step until the action is not WAIT/STARTED (bounded).
fn settle(exec: u64, guard: LoadGuardV1) -> LoadPayloadCompleteReplyV1 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (status, r) = complete(exec, guard);
        assert_eq!(status, OK);
        if r.action != ACTION_WAIT && r.action != ACTION_STARTED {
            return r;
        }
        assert!(Instant::now() < deadline, "load never settled");
        thread::sleep(Duration::from_millis(5));
    }
}

fn take(
    exec: u64,
    job: u64,
    guard: LoadGuardV1,
    cap: usize,
) -> (i32, LoadPayloadTakeReplyV1, Vec<u8>, u64) {
    let req = LoadPayloadTakeV1 {
        abi_version: ABI_VERSION,
        record_size: TAKE_SIZE,
        executor_token: exec,
        job_token: job,
        guard,
    };
    let mut reply = LoadPayloadTakeReplyV1::default();
    let mut out = vec![0xA5u8; cap];
    let mut required = 0u64;
    let status = unsafe {
        narwhal_load_payload_executor_take_v1(
            &req,
            &mut reply,
            if cap == 0 {
                std::ptr::null_mut()
            } else {
                out.as_mut_ptr()
            },
            cap as u64,
            &mut required,
        )
    };
    (status, reply, out, required)
}

fn drain(exec: u64) -> (i32, LoadPayloadDrainReplyV1) {
    let mut reply = LoadPayloadDrainReplyV1::default();
    let status = unsafe { narwhal_load_payload_executor_drain_v1(exec, &mut reply) };
    (status, reply)
}

fn drain_until_ok(exec: u64) -> LoadPayloadDrainReplyV1 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (status, r) = drain(exec);
        if status == OK {
            return r;
        }
        assert_eq!(status, BUSY);
        assert!(Instant::now() < deadline, "drain never finished: {r:?}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn real_worker_copies_fixture_and_lease_release_cleans_stage() {
    let dir = scratch("copy");
    let fixture = fs::canonicalize(FIXTURE).unwrap();
    let a = submit(0, &fixture, &dir);
    let exec = a.executor_token;
    assert_eq!(complete(exec, GUARD).1.action, ACTION_STARTED);
    let ready = settle(exec, GUARD);
    assert_eq!((ready.action, ready.job_token), (ACTION_READY, a.job_token));
    // Capacity too small: required length reported, nothing else written, no state change.
    let (status, reply, out, required) = take(exec, a.job_token, GUARD, 4);
    assert_eq!(status, CAPACITY);
    assert!(required > 4);
    assert_eq!(out, vec![0xA5; 4]);
    assert_eq!(reply.lease_token, 0);
    let (status, reply, out, required) = take(exec, a.job_token, GUARD, 4096);
    assert_eq!(status, OK);
    let stage = PathBuf::from(std::str::from_utf8(&out[..required as usize]).unwrap());
    assert_eq!(out[required as usize], 0xA5, "no bytes past the path");
    let staged = fs::read(&stage).unwrap();
    let original = fs::read(&fixture).unwrap();
    assert!(staged.starts_with(FIXTURE_MAGIC));
    assert_eq!(staged.len() as u64, FIXTURE_LEN);
    assert_eq!(reply.byte_len, FIXTURE_LEN);
    assert_eq!(staged, original);
    assert_eq!(reply.sha256, <[u8; 32]>::from(Sha256::digest(&original)));
    // Duplicate take is stale; lease release removes the stage exactly once.
    assert_eq!(take(exec, a.job_token, GUARD, 4096).0, STALE);
    assert_eq!(
        narwhal_load_payload_executor_cancel_v1(exec, reply.lease_token),
        OK
    );
    assert!(!stage.exists());
    assert_eq!(
        narwhal_load_payload_executor_cancel_v1(exec, reply.lease_token),
        STALE
    );
    let d = drain_until_ok(exec);
    assert_eq!((d.live_payloads, d.outstanding_leases), (0, 0));
    assert!(stage_files(&dir).is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn newer_request_discards_running_a_once_and_only_b_becomes_ready() {
    let dir = scratch("ab");
    let pipe = fifo(&dir, "a.pipe");
    let fixture = fs::canonicalize(FIXTURE).unwrap();
    let a = submit(0, &pipe, &dir);
    let exec = a.executor_token;
    assert_eq!(complete(exec, GUARD).1.action, ACTION_STARTED);
    let b = submit(exec, &fixture, &dir);
    assert_ne!(a.job_token, b.job_token);
    assert_eq!(b.replaced_job_token, 0, "A was running, not pending");
    // A's worker is blocked on the pipe: still working.
    assert_eq!(complete(exec, GUARD).1.action, ACTION_WAIT);
    feed(&pipe, b"partial");
    let first = settle(exec, GUARD);
    assert_eq!(
        (first.action, first.job_token),
        (ACTION_DISCARDED, a.job_token)
    );
    assert_eq!(first.disposed_payloads, 1);
    let ready = settle(exec, GUARD);
    assert_eq!((ready.action, ready.job_token), (ACTION_READY, b.job_token));
    assert_eq!(ready.disposed_payloads, 1, "A disposed exactly once");
    assert_eq!(ready.live_payloads, 1, "only B is live");
    assert_eq!(take(exec, a.job_token, GUARD, 4096).0, STALE);
    let stages = stage_files(&dir);
    assert_eq!(stages.len(), 1);
    assert_eq!(fs::read(&stages[0]).unwrap(), fs::read(&fixture).unwrap());
    let d = drain_until_ok(exec);
    assert_eq!((d.live_payloads, d.disposed_payloads), (0, 2));
    assert!(stage_files(&dir).is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn close_before_b_completes_rejects_work_and_drains_to_zero_live_payloads() {
    let dir = scratch("close");
    let pipe = fifo(&dir, "b.pipe");
    let fixture = fs::canonicalize(FIXTURE).unwrap();
    let b = submit(0, &pipe, &dir);
    let exec = b.executor_token;
    assert_eq!(complete(exec, GUARD).1.action, ACTION_STARTED);
    let (status, busy) = drain(exec);
    assert_eq!(status, BUSY, "a running worker keeps the executor alive");
    assert_eq!(busy.running_workers, 1);
    assert_eq!(submit_raw(exec, &fixture, &dir, 0).0, CLOSED);
    assert_eq!(complete(exec, GUARD).0, CLOSED);
    assert_eq!(take(exec, b.job_token, GUARD, 4096).0, CLOSED);
    // B's worker completes successfully after close: its payload must not survive.
    feed(&pipe, &fs::read(&fixture).unwrap());
    let d = drain_until_ok(exec);
    assert_eq!(d.running_workers, 0);
    assert_eq!(
        d.live_payloads, 0,
        "completion after close retained a payload"
    );
    assert_eq!(d.disposed_payloads, 1);
    assert!(stage_files(&dir).is_empty());
    assert_eq!(drain(exec).0, ABSENT, "freed after drain");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn changed_revision_prevents_commit() {
    let dir = scratch("rev");
    let fixture = fs::canonicalize(FIXTURE).unwrap();
    // Changed before take: stepping discards.
    let a = submit(0, &fixture, &dir);
    let exec = a.executor_token;
    assert_eq!(settle(exec, GUARD).action, ACTION_READY);
    let edited = LoadGuardV1 {
        state: GUARD.state + 1,
        ..GUARD
    };
    let r = settle(exec, edited);
    assert_eq!(
        (r.action, r.job_token, r.live_payloads),
        (ACTION_DISCARDED, a.job_token, 0)
    );
    assert!(stage_files(&dir).is_empty());
    // Changed at take: take refuses and disposes.
    let b = submit(exec, &fixture, &dir);
    assert_eq!(settle(exec, GUARD).action, ACTION_READY);
    // Room for any stage path: a gate scratch temp dir is longer than 64 bytes, and a
    // short buffer would refuse with CAPACITY before the revision is checked.
    let (status, reply, out, _) = take(exec, b.job_token, edited, 4096);
    assert_eq!(status, STALE);
    assert_eq!(reply.lease_token, 0);
    assert!(out.iter().all(|b| *b == 0xA5), "no output on refusal");
    assert!(stage_files(&dir).is_empty());
    let d = drain_until_ok(exec);
    assert_eq!((d.live_payloads, d.disposed_payloads), (0, 2));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancellation_stops_worker_and_cleans_stage() {
    let dir = scratch("cancel");
    let pipe = fifo(&dir, "c.pipe");
    let a = submit(0, &pipe, &dir);
    let exec = a.executor_token;
    assert_eq!(complete(exec, GUARD).1.action, ACTION_STARTED);
    assert_eq!(
        narwhal_load_payload_executor_cancel_v1(exec, a.job_token),
        OK
    );
    feed(&pipe, &[7u8; 200_000]);
    let r = settle(exec, GUARD);
    assert_eq!((r.action, r.live_payloads), (ACTION_DISCARDED, 0));
    assert!(stage_files(&dir).is_empty());
    assert_eq!(
        narwhal_load_payload_executor_cancel_v1(exec, a.job_token),
        STALE
    );
    assert_eq!(drain_until_ok(exec).live_payloads, 0);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn missing_source_fails_without_a_stage() {
    let dir = scratch("missing");
    let a = submit(0, &dir.join("absent.3dm"), &dir);
    let r = settle(a.executor_token, GUARD);
    assert_eq!((r.action, r.live_payloads), (ACTION_FAILED, 0));
    assert!(stage_files(&dir).is_empty());
    drain_until_ok(a.executor_token);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn malformed_records_are_refused_without_writes() {
    let dir = scratch("abi");
    let fixture = fs::canonicalize(FIXTURE).unwrap();
    let s = fixture.to_str().unwrap().as_bytes();
    let d = dir.to_str().unwrap().as_bytes();
    let good = LoadPayloadSubmitV1 {
        abi_version: ABI_VERSION,
        record_size: SUBMIT_SIZE,
        executor_token: 0,
        guard: GUARD,
        flags: 0,
        reserved: 0,
        source_path: s.as_ptr(),
        source_path_len: s.len() as u64,
        stage_dir: d.as_ptr(),
        stage_dir_len: d.len() as u64,
    };
    let bad_utf8 = [0xFFu8, 0xFE];
    let cases = [
        (
            LoadPayloadSubmitV1 {
                abi_version: 2,
                ..good
            },
            INVALID,
        ),
        (
            LoadPayloadSubmitV1 {
                record_size: SUBMIT_SIZE - 8,
                ..good
            },
            INVALID,
        ),
        (
            LoadPayloadSubmitV1 {
                flags: 0x80,
                ..good
            },
            INVALID,
        ),
        (
            LoadPayloadSubmitV1 {
                source_path: std::ptr::null(),
                ..good
            },
            INVALID,
        ),
        (
            LoadPayloadSubmitV1 {
                source_path: bad_utf8.as_ptr(),
                source_path_len: 2,
                ..good
            },
            INVALID,
        ),
        (
            LoadPayloadSubmitV1 {
                source_path_len: 10_000,
                ..good
            },
            LIMIT,
        ),
        (
            LoadPayloadSubmitV1 {
                stage_dir_len: d.len() as u64 - 1,
                ..good
            },
            INVALID,
        ),
        (
            LoadPayloadSubmitV1 {
                executor_token: u64::MAX,
                ..good
            },
            ABSENT,
        ),
        (
            LoadPayloadSubmitV1 {
                guard: LoadGuardV1 { model: 0, ..GUARD },
                ..good
            },
            INVALID,
        ),
    ];
    for (i, (req, expected)) in cases.iter().enumerate() {
        let mut reply = LoadPayloadSubmitReplyV1 {
            executor_token: 0xDEAD,
            ..Default::default()
        };
        let status = unsafe { narwhal_load_payload_executor_submit_v1(req, &mut reply) };
        assert_eq!(status, *expected, "case {i}");
        assert_eq!(reply.executor_token, 0xDEAD, "case {i} wrote output");
    }
    assert_eq!(
        unsafe { narwhal_load_payload_executor_submit_v1(&good, std::ptr::null_mut()) },
        INVALID
    );
    let mut reply = LoadPayloadCompleteReplyV1 {
        job_token: 9,
        ..Default::default()
    };
    let req = LoadPayloadCompleteV1 {
        abi_version: 0,
        record_size: COMPLETE_SIZE,
        ..Default::default()
    };
    assert_eq!(
        unsafe { narwhal_load_payload_executor_complete_v1(&req, &mut reply) },
        INVALID
    );
    assert_eq!(reply.job_token, 9);
    let req = LoadPayloadTakeV1 {
        abi_version: ABI_VERSION,
        record_size: TAKE_SIZE + 8,
        ..Default::default()
    };
    let mut treply = LoadPayloadTakeReplyV1::default();
    let mut required = 77u64;
    assert_eq!(
        unsafe {
            narwhal_load_payload_executor_take_v1(
                &req,
                &mut treply,
                std::ptr::null_mut(),
                0,
                &mut required,
            )
        },
        INVALID
    );
    assert_eq!(required, 77);
    assert_eq!(narwhal_load_payload_executor_cancel_v1(u64::MAX, 1), ABSENT);
    assert_eq!(drain(u64::MAX).0, ABSENT);
    fs::remove_dir_all(dir).unwrap();
}
