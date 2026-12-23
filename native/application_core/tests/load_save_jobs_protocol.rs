// SPDX-License-Identifier: GPL-3.0-or-later
//! C ABI protocol tests for Rust-owned load and save job queues.
//!
//! Covers the native protocol assertions migrated from `spike/test_native_load_jobs.py`
//! directly across `narwhal_{load,save}_jobs_{abi,json}` without modifying `src/`.

extern crate narwhal_application_core;

use serde_json::{Value, json};
use std::sync::Mutex;

// Queue IDs belong to process-global ABI registries. Keep each protocol transaction
// isolated so another test cannot allocate between the two sizing-purity controls.
static LOAD_PROTOCOL: Mutex<()> = Mutex::new(());
static SAVE_PROTOCOL: Mutex<()> = Mutex::new(());

unsafe extern "C" {
    fn narwhal_load_jobs_abi() -> u32;
    fn narwhal_load_jobs_json(
        input: *const u8,
        length: usize,
        output: *mut u8,
        capacity: usize,
    ) -> isize;
    fn narwhal_save_jobs_abi() -> u32;
    fn narwhal_save_jobs_json(
        input: *const u8,
        length: usize,
        output: *mut u8,
        capacity: usize,
    ) -> isize;
}

fn load_raw(input: &[u8], capacity: usize) -> (isize, Vec<u8>) {
    let mut out = vec![0xa5; capacity];
    let n =
        unsafe { narwhal_load_jobs_json(input.as_ptr(), input.len(), out.as_mut_ptr(), capacity) };
    (n, out)
}

fn load_call(v: Value) -> Value {
    let input = serde_json::to_vec(&v).unwrap();
    let (n, out) = load_raw(&input, 4096);
    assert!((1..=4096).contains(&n), "unexpected load reply size {n}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn load_ok(v: Value) -> Value {
    let reply = load_call(v);
    assert_eq!(reply["status"], "ok", "{reply}");
    reply
}

fn save_raw(input: &[u8], capacity: usize) -> (isize, Vec<u8>) {
    let mut out = vec![0xa5; capacity];
    let n =
        unsafe { narwhal_save_jobs_json(input.as_ptr(), input.len(), out.as_mut_ptr(), capacity) };
    (n, out)
}

fn save_call(v: Value) -> Value {
    let input = serde_json::to_vec(&v).unwrap();
    let (n, out) = save_raw(&input, 4096);
    assert!((1..=4096).contains(&n), "unexpected save reply size {n}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn save_ok(v: Value) -> Value {
    let reply = save_call(v);
    assert_eq!(reply["status"], "ok", "{reply}");
    reply
}

fn guard() -> Value {
    json!({
        "model": 1,
        "context": 2,
        "serial": 3,
        "state": 4,
        "generation": null,
        "path": null,
    })
}

struct LoadQueue(u64);
impl LoadQueue {
    fn new() -> Self {
        Self(load_ok(json!({"op": "create"}))["queue"].as_u64().unwrap())
    }
    fn req(&self, mut v: Value) -> Value {
        v["queue"] = self.0.into();
        v
    }
    fn ok(&self, v: Value) -> Value {
        load_ok(self.req(v))
    }
    fn err(&self, v: Value) -> Value {
        let reply = load_call(self.req(v));
        assert_eq!(reply["status"], "error", "{reply}");
        reply
    }
}
impl Drop for LoadQueue {
    fn drop(&mut self) {
        let _ = load_call(json!({"op": "close", "queue": self.0}));
    }
}

struct SaveQueue(u64);
impl SaveQueue {
    fn new() -> Self {
        Self(save_ok(json!({"op": "create"}))["queue"].as_u64().unwrap())
    }
    fn req(&self, mut v: Value) -> Value {
        v["queue"] = self.0.into();
        v
    }
    fn ok(&self, v: Value) -> Value {
        save_ok(self.req(v))
    }
    fn err(&self, v: Value) -> Value {
        let reply = save_call(self.req(v));
        assert_eq!(reply["status"], "error", "{reply}");
        reply
    }
}
impl Drop for SaveQueue {
    fn drop(&mut self) {
        let _ = save_call(json!({"op": "close", "queue": self.0}));
    }
}

#[test]
fn load_jobs_abi_guard_refuses_commit_on_changed_state() {
    let _protocol = LOAD_PROTOCOL.lock().unwrap();
    assert_eq!(unsafe { narwhal_load_jobs_abi() }, 1);
    let q = LoadQueue::new();
    let job = q.ok(json!({"op": "request", "guard": guard(), "strict": true}))["job"].clone();
    assert_eq!(
        q.ok(json!({"op": "tick", "guard": guard(), "paused": false}))["action"],
        "start"
    );
    q.ok(json!({"op": "complete", "job": job, "success": true}));
    let mut changed = guard();
    changed["state"] = json!(99);
    assert_eq!(
        q.ok(json!({"op": "tick", "guard": changed, "paused": false}))["action"],
        "cancel"
    );
}

#[test]
fn load_jobs_abi_hydration_and_final_guard_check() {
    let _protocol = LOAD_PROTOCOL.lock().unwrap();
    let q = LoadQueue::new();
    let job = q.ok(json!({"op": "request", "guard": guard(), "strict": true}))["job"].clone();
    q.ok(json!({"op": "tick", "guard": guard(), "paused": false}));
    q.ok(json!({"op": "complete", "job": job, "success": true}));
    q.err(json!({"op": "hydrated", "job": job, "success": true}));
    assert_eq!(
        q.ok(json!({"op": "tick", "guard": guard(), "paused": false}))["action"],
        "hydrate"
    );
    q.ok(json!({"op": "hydrated", "job": job, "success": true}));
    assert_eq!(
        q.ok(json!({"op": "tick", "guard": guard(), "paused": false}))["action"],
        "commit"
    );
}

#[test]
fn load_jobs_abi_undersized_output_never_executes_create() {
    let _protocol = LOAD_PROTOCOL.lock().unwrap();
    let first = LoadQueue::new();
    let payload = br#"{"op":"create"}"#;
    let (required, out) = load_raw(payload, 1);
    assert!(required > 1);
    assert_eq!(out, vec![0xa5]);
    let second = LoadQueue::new();
    assert_eq!(second.0, first.0 + 1);
}

#[test]
fn load_jobs_abi_invalid_requests_preserve_pending_job() {
    let _protocol = LOAD_PROTOCOL.lock().unwrap();
    let q = LoadQueue::new();
    let job = q.ok(json!({"op": "request", "guard": guard(), "strict": true}))["job"].clone();
    let mut bad_guard = guard();
    bad_guard["path"] = json!("x".repeat(8193));
    q.err(json!({"op": "request", "guard": bad_guard, "strict": true}));
    q.err(json!({"op": "complete", "job": job, "success": true}));
    assert_eq!(
        q.ok(json!({"op": "tick", "guard": guard(), "paused": false}))["job"],
        job
    );
    q.ok(json!({"op": "complete", "job": job, "success": false}));
    assert_eq!(
        q.ok(json!({"op": "tick", "guard": guard(), "paused": false}))["action"],
        "error"
    );
}

#[test]
fn save_jobs_abi_running_retained_and_pending_replaced() {
    let _protocol = SAVE_PROTOCOL.lock().unwrap();
    assert_eq!(unsafe { narwhal_save_jobs_abi() }, 2);
    let q = SaveQueue::new();
    let first = q.ok(json!({"op": "enqueue", "autosave": false}));
    let second = q.ok(json!({"op": "enqueue", "autosave": false}));
    let newest = q.ok(json!({"op": "enqueue", "autosave": false}));
    assert_eq!(first["action"], "start");
    assert_eq!(newest["replaced"], second["job"]);
    assert_eq!(q.ok(json!({"op": "info"}))["job"], first["job"]);
    assert_eq!(q.ok(json!({"op": "intended"}))["job"], newest["job"]);
    q.err(json!({"op": "close"}));
    q.ok(json!({"op": "finish", "job": first["job"], "failed": true}));
    assert_eq!(q.ok(json!({"op": "next"}))["job"], newest["job"]);
    q.ok(json!({"op": "finish", "job": newest["job"], "failed": true}));
}

#[test]
fn save_jobs_abi_busy_autosave_cannot_replace_user_save() {
    let _protocol = SAVE_PROTOCOL.lock().unwrap();
    let q = SaveQueue::new();
    let first = q.ok(json!({"op": "enqueue", "autosave": false}));
    assert_eq!(
        q.ok(json!({"op": "enqueue", "autosave": true}))["action"],
        "declined"
    );
    assert_eq!(q.ok(json!({"op": "info"}))["job"], first["job"]);
    q.ok(json!({"op": "finish", "job": first["job"], "failed": true}));
    assert_eq!(q.ok(json!({"op": "info"}))["action"], "idle");
}

#[test]
fn save_jobs_abi_undersized_output_never_executes_create() {
    let _protocol = SAVE_PROTOCOL.lock().unwrap();
    let first = SaveQueue::new();
    let payload = br#"{"op":"create"}"#;
    let (required, out) = save_raw(payload, 1);
    assert!(required > 1);
    assert_eq!(out, vec![0xa5]);
    let second = SaveQueue::new();
    assert_eq!(second.0, first.0 + 1);
}
