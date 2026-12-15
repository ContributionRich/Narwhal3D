// SPDX-License-Identifier: GPL-3.0-or-later
//! C ABI protocol and FFI safety tests for the shared recent-files (MRU) contract (#519).

extern crate narwhal_application_core;

use narwhal_application_core::{
    MAX_OUTPUT_CAPACITY, MIN_OUTPUT_CAPACITY, narwhal_recent_files_abi, narwhal_recent_files_json,
};
use serde_json::{Value, json};
use std::fs;
use std::mem::MaybeUninit;
use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "narwhal-recent-abi-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

fn call_uninit(input: &[u8], capacity: usize) -> (isize, Vec<u8>) {
    let mut uninit: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); capacity];
    let written = unsafe {
        narwhal_recent_files_json(
            input.as_ptr(),
            input.len(),
            uninit.as_mut_ptr().cast::<u8>(),
            capacity,
        )
    };
    let mut out = Vec::new();
    if written > 0 && (written as usize) <= capacity {
        out.reserve(written as usize);
        for slot in &uninit[..written as usize] {
            // SAFETY: ABI wrote `written` initialized bytes into the prefix.
            out.push(unsafe { slot.assume_init() });
        }
    }
    (written, out)
}

fn call_json(req: Value) -> Value {
    let input = serde_json::to_vec(&req).unwrap();
    let (n, out) = call_uninit(&input, MIN_OUTPUT_CAPACITY);
    assert!(
        (1..=MIN_OUTPUT_CAPACITY as isize).contains(&n),
        "unexpected reply size {n}"
    );
    serde_json::from_slice(&out).unwrap()
}

#[test]
fn abi_version_is_one() {
    assert_eq!(narwhal_recent_files_abi(), 1);
}

#[test]
fn ffi_safety_null_capacity_utf8_json_and_overlap() {
    // Null output -> -1
    let probe = br#"{"op":"items","store":"x"}"#;
    let rc = unsafe {
        narwhal_recent_files_json(
            probe.as_ptr(),
            probe.len(),
            std::ptr::null_mut(),
            MIN_OUTPUT_CAPACITY,
        )
    };
    assert_eq!(rc, -1);

    // Oversized output capacity -> -1
    let mut uninit = MaybeUninit::<u8>::uninit();
    let rc = unsafe {
        narwhal_recent_files_json(
            probe.as_ptr(),
            probe.len(),
            uninit.as_mut_ptr(),
            MAX_OUTPUT_CAPACITY + 1,
        )
    };
    assert_eq!(rc, -1);

    // Short capacity (< 4096) that still fits the compact error JSON
    let (n, out) = call_uninit(probe, 64);
    assert!(n > 0 && (n as usize) <= 64);
    let reply: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(reply["status"], "error");
    assert_eq!(reply["code"], "output_too_small");

    // Short capacity (< 4096) too small even for the error JSON -> required length, no copy
    let (n, out) = call_uninit(probe, 8);
    assert!(n as usize > 8);
    assert!(out.is_empty());

    // Null input with valid output -> null_input JSON
    let mut uninit: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); MIN_OUTPUT_CAPACITY];
    let n = unsafe {
        narwhal_recent_files_json(
            std::ptr::null(),
            0,
            uninit.as_mut_ptr().cast::<u8>(),
            MIN_OUTPUT_CAPACITY,
        )
    };
    assert!(n > 0 && (n as usize) <= MIN_OUTPUT_CAPACITY);
    let bytes: Vec<u8> = uninit[..n as usize]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let reply: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply["code"], "null_input");

    // Invalid UTF-8 -> invalid_utf8 JSON
    let (n, out) = call_uninit(&[0xff, 0xfe, 0x80], MIN_OUTPUT_CAPACITY);
    assert!(n > 0);
    let reply: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(reply["code"], "invalid_utf8");

    // Invalid JSON -> error JSON
    let (n, out) = call_uninit(b"{not json", MIN_OUTPUT_CAPACITY);
    assert!(n > 0);
    let reply: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(reply["status"], "error");

    // Unknown field rejected (deny_unknown_fields)
    let reply = call_json(json!({"op": "items", "store": "x", "extra": 1}));
    assert_eq!(reply["status"], "error");

    // Invalid store / path / limit rejected
    assert_eq!(
        call_json(json!({"op": "items", "store": ""}))["code"],
        "invalid_store"
    );
    assert_eq!(
        call_json(json!({"op": "add", "store": "s", "path": ""}))["code"],
        "invalid_path"
    );
    assert_eq!(
        call_json(json!({"op": "items", "store": "s", "limit": 0}))["code"],
        "invalid_limit"
    );

    // Overlapping input and output buffer (same allocation!)
    let root = scratch("overlap");
    let store = root.join("recent.json");
    let model = root.join("overlap.3dm");
    fs::write(&model, b"ok").unwrap();
    let req = serde_json::to_vec(&json!({
        "op": "add",
        "store": store.to_string_lossy(),
        "path": model.to_string_lossy(),
    }))
    .unwrap();
    let mut shared = vec![0u8; MIN_OUTPUT_CAPACITY];
    shared[..req.len()].copy_from_slice(&req);
    let n = unsafe {
        narwhal_recent_files_json(
            shared.as_ptr(),
            req.len(),
            shared.as_mut_ptr(),
            shared.len(),
        )
    };
    assert!(n > 0 && (n as usize) <= shared.len());
    let reply: Value = serde_json::from_slice(&shared[..n as usize]).unwrap();
    assert_eq!(reply["status"], "ok");
    assert_eq!(reply["path"], model.to_string_lossy().as_ref());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn abi_round_trip_dedup_limit_existence_tolerant_load_and_atomic_save() {
    let root = scratch("roundtrip");
    let store = root.join("recent.json");
    let sub = root.join("a");
    fs::create_dir_all(&sub).unwrap();
    let target = sub.join("x.3dm");
    fs::write(&target, b"model").unwrap();

    // Dedup via a/../a/x.3dm vs a/x.3dm
    let dotdot = root.join("a").join("..").join("a").join("x.3dm");
    let r1 = call_json(json!({
        "op": "add",
        "store": store.to_string_lossy(),
        "path": dotdot.to_string_lossy(),
    }));
    assert_eq!(r1["status"], "ok");
    let r2 = call_json(json!({
        "op": "add",
        "store": store.to_string_lossy(),
        "path": target.to_string_lossy(),
    }));
    assert_eq!(r2["status"], "ok");
    assert_eq!(r1["path"], r2["path"]);
    let listed = call_json(json!({
        "op": "items",
        "store": store.to_string_lossy(),
    }));
    assert_eq!(listed["items"], json!([target.to_string_lossy()]));

    // Missing file hidden by items, preserved in store
    let missing = root.join("missing.3dm");
    let _ = call_json(json!({
        "op": "add",
        "store": store.to_string_lossy(),
        "path": missing.to_string_lossy(),
    }));
    let visible = call_json(json!({
        "op": "items",
        "store": store.to_string_lossy(),
    }));
    assert_eq!(visible["items"], json!([target.to_string_lossy()]));
    let all = call_json(json!({
        "op": "items",
        "store": store.to_string_lossy(),
        "include_missing": true,
    }));
    assert_eq!(
        all["items"],
        json!([missing.to_string_lossy(), target.to_string_lossy()])
    );

    // 11th add drops oldest
    for i in 0..11 {
        let p = root.join(format!("f{i}.3dm"));
        fs::write(&p, b"m").unwrap();
        let res = call_json(json!({
            "op": "add",
            "store": store.to_string_lossy(),
            "path": p.to_string_lossy(),
        }));
        assert_eq!(res["status"], "ok");
    }
    let after11 = call_json(json!({
        "op": "items",
        "store": store.to_string_lossy(),
    }));
    let items = after11["items"].as_array().unwrap();
    assert_eq!(items.len(), 10);
    assert_eq!(items[0], root.join("f10.3dm").to_string_lossy().as_ref());
    assert_eq!(items[9], root.join("f1.3dm").to_string_lossy().as_ref());

    // No temp files left behind
    let tmp_count = fs::read_dir(&root)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .count();
    assert_eq!(tmp_count, 0);

    // Corrupt store loads as empty
    fs::write(&store, "{truncated").unwrap();
    let corrupt = call_json(json!({
        "op": "items",
        "store": store.to_string_lossy(),
    }));
    assert_eq!(corrupt["items"], json!([]));

    // Bare array loads cleanly
    fs::write(&store, serde_json::to_vec(&json!([target])).unwrap()).unwrap();
    let bare = call_json(json!({
        "op": "items",
        "store": store.to_string_lossy(),
    }));
    assert_eq!(bare["items"], json!([target.to_string_lossy()]));

    fs::remove_dir_all(root).unwrap();
}
