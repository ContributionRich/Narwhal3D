// SPDX-License-Identifier: GPL-3.0-or-later
use narwhal_application_core::{narwhal_selection_state_abi, narwhal_selection_state_json};
use serde_json::{Value, json};
use std::mem::MaybeUninit;

fn call_raw(input: &[u8], capacity: usize) -> (isize, Vec<u8>) {
    let mut out = vec![0xa5_u8; capacity];
    let used = unsafe {
        narwhal_selection_state_json(input.as_ptr(), input.len(), out.as_mut_ptr(), capacity)
    };
    (used, out)
}

fn req(v: Value) -> Value {
    let data = serde_json::to_vec(&v).unwrap();
    let (n, out) = call_raw(&data, 4096);
    assert!((0..=4096).contains(&n), "unexpected len {n}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn close_doc(doc: u64) {
    assert_eq!(req(json!({"op": "close", "doc": doc}))["status"], "ok");
}

#[test]
fn abi_version_is_one() {
    assert_eq!(narwhal_selection_state_abi(), 1);
}

#[test]
fn two_commands_make_sel_last_return_only_second_batch() {
    let doc = req(json!({"op": "create"}))["doc"].as_u64().unwrap();
    assert_eq!(
        req(json!({"op": "begin_command", "doc": doc}))["status"],
        "ok"
    );
    assert_eq!(
        req(json!({"op": "record_created", "doc": doc, "name": "Rect1"}))["status"],
        "ok"
    );
    assert_eq!(
        req(json!({"op": "record_created", "doc": doc, "name": "Rect2"}))["status"],
        "ok"
    );
    assert_eq!(
        req(json!({"op": "last_batch", "doc": doc}))["names"],
        json!(["Rect1", "Rect2"])
    );

    assert_eq!(
        req(json!({"op": "begin_command", "doc": doc}))["status"],
        "ok"
    );
    assert_eq!(
        req(json!({"op": "record_created", "doc": doc, "name": "Line1"}))["status"],
        "ok"
    );
    assert_eq!(
        req(json!({"op": "last_batch", "doc": doc}))["names"],
        json!(["Line1"])
    );
    assert_eq!(
        req(json!({"op": "last_created", "doc": doc}))["names"],
        json!(["Rect1", "Rect2", "Line1"])
    );
    close_doc(doc);
}

#[test]
fn selection_change_and_empty_selection_preserve_sel_prev() {
    let doc = req(json!({"op": "create"}))["doc"].as_u64().unwrap();
    assert_eq!(
        req(json!({"op": "previous_selection", "doc": doc}))["names"],
        Value::Null
    );

    let r1 = req(json!({"op": "selection_changed", "doc": doc, "names": ["A", "B"]}));
    assert_eq!(r1["status"], "ok");
    assert_eq!(r1["generation"], json!(1));
    assert_eq!(
        req(json!({"op": "previous_selection", "doc": doc}))["names"],
        json!([])
    );

    let r2 = req(json!({"op": "selection_changed", "doc": doc, "names": ["C"]}));
    assert_eq!(r2["generation"], json!(2));
    assert_eq!(
        req(json!({"op": "previous_selection", "doc": doc}))["names"],
        json!(["A", "B"])
    );

    // Empty selection change moves ["C"] into SelPrev rather than erasing it.
    let r3 = req(json!({"op": "selection_changed", "doc": doc, "names": []}));
    assert_eq!(r3["generation"], json!(3));
    assert_eq!(
        req(json!({"op": "previous_selection", "doc": doc}))["names"],
        json!(["C"])
    );
    assert_eq!(
        req(json!({"op": "current_selection", "doc": doc}))["names"],
        json!([])
    );
    close_doc(doc);
}

#[test]
fn per_document_isolation_across_ffi() {
    let d1 = req(json!({"op": "create"}))["doc"].as_u64().unwrap();
    let d2 = req(json!({"op": "create"}))["doc"].as_u64().unwrap();
    assert_ne!(d1, d2);

    req(json!({"op": "begin_command", "doc": d1}));
    req(json!({"op": "record_created", "doc": d1, "name": "D1_A"}));
    req(json!({"op": "selection_changed", "doc": d1, "names": ["D1_A"]}));

    req(json!({"op": "begin_command", "doc": d2}));
    req(json!({"op": "record_created", "doc": d2, "name": "D2_B"}));
    req(json!({"op": "selection_changed", "doc": d2, "names": ["D2_B"]}));
    req(json!({"op": "selection_changed", "doc": d2, "names": []}));

    assert_eq!(
        req(json!({"op": "last_batch", "doc": d1}))["names"],
        json!(["D1_A"])
    );
    assert_eq!(
        req(json!({"op": "last_batch", "doc": d2}))["names"],
        json!(["D2_B"])
    );
    assert_eq!(
        req(json!({"op": "previous_selection", "doc": d1}))["names"],
        json!([])
    );
    assert_eq!(
        req(json!({"op": "previous_selection", "doc": d2}))["names"],
        json!(["D2_B"])
    );

    close_doc(d1);
    assert_eq!(
        req(json!({"op": "last_batch", "doc": d1}))["code"],
        "unknown_doc"
    );
    assert_eq!(
        req(json!({"op": "last_batch", "doc": d2}))["names"],
        json!(["D2_B"])
    );
    close_doc(d2);
}

#[test]
fn ffi_maybe_uninit_output_buffer_is_sound() {
    let input = br#"{"op":"create"}"#;
    let mut uninit = [MaybeUninit::<u8>::uninit(); 4096];
    let n = unsafe {
        narwhal_selection_state_json(
            input.as_ptr(),
            input.len(),
            uninit.as_mut_ptr().cast::<u8>(),
            uninit.len(),
        )
    };
    assert!(n > 0 && (n as usize) <= uninit.len());
    let initialized =
        unsafe { std::slice::from_raw_parts(uninit.as_ptr().cast::<u8>(), n as usize) };
    let reply: Value = serde_json::from_slice(initialized).unwrap();
    assert_eq!(reply["status"], "ok");
    close_doc(reply["doc"].as_u64().unwrap());
}

#[test]
fn ffi_overlapping_input_and_output_buffer_is_supported() {
    let input = br#"{"op":"create"}"#;
    let mut buf = vec![0_u8; 4096];
    buf[..input.len()].copy_from_slice(input);
    let n = unsafe {
        narwhal_selection_state_json(buf.as_ptr(), input.len(), buf.as_mut_ptr(), buf.len())
    };
    assert!(n > 0 && (n as usize) <= buf.len());
    let reply: Value = serde_json::from_slice(&buf[..n as usize]).unwrap();
    assert_eq!(reply["status"], "ok");
    close_doc(reply["doc"].as_u64().unwrap());
}

#[test]
fn ffi_null_capacity_and_invalid_utf8_fail_closed() {
    let mut out = [0_u8; 4096];
    let input = br#"{"op":"create"}"#;

    // Null output -> -1.
    assert_eq!(
        unsafe {
            narwhal_selection_state_json(input.as_ptr(), input.len(), std::ptr::null_mut(), 4096)
        },
        -1
    );
    // Capacity > MAX_OUTPUT_CAPACITY -> -1.
    assert_eq!(
        unsafe {
            narwhal_selection_state_json(
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                512 * 1024 * 1024 + 1,
            )
        },
        -1
    );
    // Capacity < MIN_OUTPUT_CAPACITY -> output_too_small JSON without executing request.
    let n =
        unsafe { narwhal_selection_state_json(input.as_ptr(), input.len(), out.as_mut_ptr(), 128) };
    assert!(n > 0 && (n as usize) <= 128);
    assert_eq!(
        serde_json::from_slice::<Value>(&out[..n as usize]).unwrap()["code"],
        "output_too_small"
    );
    // Null input -> null_input JSON.
    let n =
        unsafe { narwhal_selection_state_json(std::ptr::null(), 0, out.as_mut_ptr(), out.len()) };
    assert_eq!(
        serde_json::from_slice::<Value>(&out[..n as usize]).unwrap()["code"],
        "null_input"
    );
    // Oversized request length -> request_too_large JSON (checked before reading input).
    let n = unsafe {
        narwhal_selection_state_json(
            input.as_ptr(),
            32 * 1024 * 1024 + 1,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(
        serde_json::from_slice::<Value>(&out[..n as usize]).unwrap()["code"],
        "request_too_large"
    );
    // Invalid UTF-8 -> invalid_utf8 JSON.
    let bad_utf8 = [0xff_u8, 0xfe, 0xfd];
    let (n, out) = call_raw(&bad_utf8, 4096);
    assert_eq!(
        serde_json::from_slice::<Value>(&out[..n as usize]).unwrap()["code"],
        "invalid_utf8"
    );
}

#[test]
fn ffi_read_capacity_negotiation_does_not_write_partial_output() {
    let doc = req(json!({"op": "create"}))["doc"].as_u64().unwrap();
    let long_names: Vec<String> = (0..120)
        .map(|i| format!("Obj_{i:04}_{}", "x".repeat(40)))
        .collect();
    req(json!({"op": "selection_changed", "doc": doc, "names": long_names}));

    let query = serde_json::to_vec(&json!({"op": "current_selection", "doc": doc})).unwrap();
    let (needed, out) = call_raw(&query, 4096);
    assert!(needed > 4096);
    assert!(
        out.iter().all(|b| *b == 0xa5),
        "undersized read must not write"
    );

    let (written, out2) = call_raw(&query, needed as usize);
    assert_eq!(written, needed);
    let reply: Value = serde_json::from_slice(&out2[..written as usize]).unwrap();
    assert_eq!(reply["status"], "ok");
    assert_eq!(reply["names"], json!(long_names));
    close_doc(doc);
}
