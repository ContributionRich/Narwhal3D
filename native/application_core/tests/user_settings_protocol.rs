// SPDX-License-Identifier: GPL-3.0-or-later
//! C ABI protocol and FFI-safety tests for Rust-owned user settings file I/O.

extern crate narwhal_application_core;

use serde_json::{Value, json};
use std::{
    fs,
    mem::MaybeUninit,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

unsafe extern "C" {
    fn narwhal_user_settings_abi() -> u32;
    fn narwhal_user_settings_json(
        input: *const u8,
        length: usize,
        output: *mut u8,
        capacity: usize,
    ) -> isize;
}

static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct ScratchDir(PathBuf);
impl ScratchDir {
    fn new(label: &str) -> Self {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "narwhal-user-settings-proto-{}-{label}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn call_uninit(input: &[u8], capacity: usize) -> (isize, Vec<u8>) {
    let mut buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); capacity];
    let n = unsafe {
        narwhal_user_settings_json(
            input.as_ptr(),
            input.len(),
            buf.as_mut_ptr().cast::<u8>(),
            capacity,
        )
    };
    if n > 0 && (n as usize) <= capacity {
        let written = n as usize;
        let out = buf[..written]
            .iter()
            .map(|slot| unsafe { slot.assume_init() })
            .collect();
        (n, out)
    } else {
        (n, Vec::new())
    }
}

fn call_json(req: Value) -> Value {
    let input = serde_json::to_vec(&req).unwrap();
    let (n, out) = call_uninit(&input, 4096);
    assert!(n > 0, "expected positive reply size, got {n}");
    if (n as usize) <= 4096 {
        return serde_json::from_slice(&out).unwrap();
    }
    let (n2, out2) = call_uninit(&input, n as usize);
    assert_eq!(n2, n);
    serde_json::from_slice(&out2).unwrap()
}

#[test]
fn abi_version_is_one() {
    assert_eq!(unsafe { narwhal_user_settings_abi() }, 1);
}

#[test]
fn ffi_descriptor_guards_null_short_capacity_and_invalid_inputs() {
    let req = br#"{"op":"settings_path","platform":"linux","home":"/tmp/h","override_path":"","xdg_config_home":""}"#;

    // Null output or capacity > 512 MiB returns -1 without touching buffers.
    assert_eq!(
        unsafe { narwhal_user_settings_json(req.as_ptr(), req.len(), std::ptr::null_mut(), 4096) },
        -1
    );
    let mut small = [MaybeUninit::<u8>::uninit(); 16];
    assert_eq!(
        unsafe {
            narwhal_user_settings_json(
                req.as_ptr(),
                req.len(),
                small.as_mut_ptr().cast::<u8>(),
                512 * 1024 * 1024 + 1,
            )
        },
        -1
    );

    // Null input with valid output returns JSON null_input error.
    let mut buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); 4096];
    let n = unsafe {
        narwhal_user_settings_json(
            std::ptr::null(),
            0,
            buf.as_mut_ptr().cast::<u8>(),
            buf.len(),
        )
    };
    assert!((1..=4096).contains(&n));
    let out: Vec<u8> = buf[..n as usize]
        .iter()
        .map(|s| unsafe { s.assume_init() })
        .collect();
    let parsed: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(parsed, json!({"status": "error", "code": "null_input"}));

    // Short capacity (< 4096) returns output_too_small and NEVER executes atomic_write.
    let root = ScratchDir::new("short-cap");
    let target = root.0.join("must-not-exist.json");
    let write_req = serde_json::to_vec(&json!({
        "op": "atomic_write",
        "path": target.to_string_lossy(),
        "data": {"theme": "dark"},
    }))
    .unwrap();
    let mut sentinel = vec![0xA5u8; 64];
    let n = unsafe {
        narwhal_user_settings_json(
            write_req.as_ptr(),
            write_req.len(),
            sentinel.as_mut_ptr(),
            sentinel.len(),
        )
    };
    assert!((1..=64).contains(&n));
    let parsed: Value = serde_json::from_slice(&sentinel[..n as usize]).unwrap();
    assert_eq!(
        parsed,
        json!({"status": "error", "code": "output_too_small"})
    );
    assert!(!target.exists(), "undersized output must never write file");

    // Tiny capacity (1 byte) does not touch sentinel buffer.
    let mut tiny = [0xA5u8; 1];
    let req_len = unsafe {
        narwhal_user_settings_json(write_req.as_ptr(), write_req.len(), tiny.as_mut_ptr(), 1)
    };
    assert!(req_len > 1);
    assert_eq!(tiny, [0xA5u8]);

    // Invalid UTF-8 and malformed JSON fail closed.
    let (n, out) = call_uninit(&[0xFF, 0xFE], 4096);
    assert!(n > 0);
    assert_eq!(
        serde_json::from_slice::<Value>(&out).unwrap(),
        json!({"status": "error", "code": "invalid_utf8"})
    );
    let (n, out) = call_uninit(b"{not-json", 4096);
    assert!(n > 0);
    assert_eq!(
        serde_json::from_slice::<Value>(&out).unwrap()["status"],
        "error"
    );
    let bad_field = call_json(json!({"op": "read_json", "path": "x", "bogus": 1}));
    assert_eq!(bad_field["status"], "error");
    let bad_data = call_json(json!({"op": "atomic_write", "path": "x", "data": [1, 2, 3]}));
    assert_eq!(bad_data["status"], "error");
    let empty_path = call_json(json!({"op": "read_json", "path": ""}));
    assert_eq!(
        empty_path,
        json!({"status": "error", "code": "invalid_path"})
    );
}

#[test]
fn ffi_overlapping_input_and_output_buffers_succeed() {
    let req = br#"{"op":"settings_path","platform":"linux","home":"/tmp/overlap","override_path":"","xdg_config_home":""}"#;
    let mut shared = vec![0u8; 4096];
    shared[..req.len()].copy_from_slice(req);
    let n = unsafe {
        narwhal_user_settings_json(
            shared.as_ptr(),
            req.len(),
            shared.as_mut_ptr(),
            shared.len(),
        )
    };
    assert!((1..=4096).contains(&n));
    let parsed: Value = serde_json::from_slice(&shared[..n as usize]).unwrap();
    assert_eq!(parsed["status"], "ok");
    let expected = PathBuf::from("/tmp/overlap")
        .join(".config")
        .join("narwhal3d")
        .join("preferences.json");
    assert_eq!(parsed["path"], expected.to_string_lossy().as_ref());

    // Partial overlap where output begins inside the input slice.
    let mut shifted = vec![0u8; 4128];
    shifted[..req.len()].copy_from_slice(req);
    let n = unsafe {
        narwhal_user_settings_json(
            shifted.as_ptr(),
            req.len(),
            shifted.as_mut_ptr().add(16),
            4096,
        )
    };
    assert!((1..=4096).contains(&n));
    let parsed: Value = serde_json::from_slice(&shifted[16..16 + n as usize]).unwrap();
    assert_eq!(parsed["status"], "ok");
}

#[test]
fn protocol_roundtrip_large_capacity_negotiation_corrupt_and_for_write_refusal() {
    let root = ScratchDir::new("protocol");
    let path = root.0.join("sub").join("preferences.json");
    let path_str = path.to_string_lossy().into_owned();

    // Missing file reads as empty object for both display and write.
    assert_eq!(
        call_json(json!({"op": "read_json", "path": path_str, "for_write": false})),
        json!({"status": "ok", "data": {}})
    );
    assert_eq!(
        call_json(json!({"op": "read_json", "path": path_str, "for_write": true})),
        json!({"status": "ok", "data": {}})
    );

    // Write large payload (> 4096 bytes) to exercise read capacity negotiation.
    let big_value = "v".repeat(6000);
    let write_reply = call_json(json!({
        "op": "atomic_write",
        "path": path_str,
        "data": {
            "theme": "dark",
            "future": {"version": 2},
            "large": big_value,
        }
    }));
    assert_eq!(write_reply, json!({"status": "ok"}));

    let read_req = serde_json::to_vec(&json!({
        "op": "read_json",
        "path": path_str,
        "for_write": false,
    }))
    .unwrap();
    let (required, _) = call_uninit(&read_req, 4096);
    assert!(
        required > 4096,
        "large payload must require capacity negotiation"
    );
    let (written, out) = call_uninit(&read_req, required as usize);
    assert_eq!(written, required);
    let parsed: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(parsed["status"], "ok");
    assert_eq!(parsed["data"]["theme"], "dark");
    assert_eq!(parsed["data"]["future"], json!({"version": 2}));
    assert_eq!(parsed["data"]["large"].as_str().unwrap().len(), 6000);

    // Corrupt / truncated JSON reads as empty for display.
    fs::write(&path, b"{\"theme\":\"dar").unwrap();
    assert_eq!(
        call_json(json!({"op": "read_json", "path": path_str, "for_write": false})),
        json!({"status": "ok", "data": {}})
    );

    // Unreadable target (directory at path) reads as {} for display, refuses for_write=true.
    let blocked = root.0.join("blocked_settings");
    fs::create_dir(&blocked).unwrap();
    let blocked_str = blocked.to_string_lossy().into_owned();
    assert_eq!(
        call_json(json!({"op": "read_json", "path": blocked_str, "for_write": false})),
        json!({"status": "ok", "data": {}})
    );
    let refused = call_json(json!({"op": "read_json", "path": blocked_str, "for_write": true}));
    assert_eq!(refused["status"], "error");
    assert!(
        refused["code"] == "permission_denied" || refused["code"] == "io_error",
        "unexpected error reply: {refused}"
    );

    // macOS resolves like Linux; an unknown platform is refused.
    assert_eq!(
        call_json(
            json!({"op": "settings_path", "platform": "darwin", "home": "/tmp/h", "override_path": "", "xdg_config_home": ""})
        ),
        json!({"status": "ok", "path": "/tmp/h/.config/narwhal3d/preferences.json"})
    );
    assert_eq!(
        call_json(json!({"op": "settings_path", "platform": "plan9", "home": "/tmp/h"})),
        json!({"status": "error", "code": "unsupported_platform"})
    );
}
