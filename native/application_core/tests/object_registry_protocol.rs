use narwhal_application_core::{
    narwhal_object_registry_abi, narwhal_object_registry_json, narwhal_object_registry_observe,
};
use serde_json::{Value, json};

fn call(input: &[u8], capacity: usize) -> (isize, Vec<u8>) {
    let mut out = vec![0xa5; capacity];
    let used = unsafe {
        narwhal_object_registry_json(input.as_ptr(), input.len(), out.as_mut_ptr(), capacity)
    };
    (used, out)
}
fn request(v: Value) -> Value {
    let data = serde_json::to_vec(&v).unwrap();
    let (n, out) = call(&data, 4096);
    assert!((0..=4096).contains(&n));
    serde_json::from_slice(&out[..n as usize]).unwrap()
}
fn close(owner: &Value) {
    assert_eq!(request(json!({"op":"close","owner":owner}))["status"], "ok");
}

#[test]
fn observation_buffers_refuse_before_dereference_or_mutation() {
    let owner = request(json!({"op":"create","rows":[]}))["owner"].clone();
    let header = serde_json::to_vec(
        &json!({"op":"prepare","owner":owner,"revision":0,"rows":[],"rebuild":false}),
    )
    .unwrap();
    let data = b"NWOBS01\0\0\0\0\0";
    let mut out = [0u8; 4096];
    let count = unsafe {
        narwhal_object_registry_observe(
            header.as_ptr(),
            header.len(),
            data.as_ptr(),
            data.len(),
            out.as_mut_ptr(),
            100,
        )
    };
    assert_eq!(
        serde_json::from_slice::<Value>(&out[..count as usize]).unwrap()["code"],
        "output_too_small"
    );
    assert_eq!(
        request(json!({"op":"info","owner":owner}))["pending"],
        false
    );
    for (h, d) in [
        (32 * 1024 * 1024 + 1, data.len()),
        (header.len(), 128 * 1024 * 1024 + 1),
    ] {
        let count = unsafe {
            narwhal_object_registry_observe(
                header.as_ptr(),
                h,
                data.as_ptr(),
                d,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(
            serde_json::from_slice::<Value>(&out[..count as usize]).unwrap()["code"],
            "request_too_large"
        );
    }
    assert_eq!(
        unsafe {
            narwhal_object_registry_observe(
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                4096,
            )
        },
        -1
    );
    close(&owner);
}

#[test]
fn observation_input_can_overlap_output_and_bad_confirmation_invalidates() {
    let owner = request(json!({"op":"create","rows":[]}))["owner"].clone();
    let header = serde_json::to_vec(
        &json!({"op":"prepare","owner":owner,"revision":0,"rows":[],"rebuild":false}),
    )
    .unwrap();
    let data = b"NWOBS01\0\0\0\0\0";
    let mut out = vec![0u8; 4096];
    out[..data.len()].copy_from_slice(data);
    let count = unsafe {
        narwhal_object_registry_observe(
            header.as_ptr(),
            header.len(),
            out.as_ptr(),
            data.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    let reply: Value = serde_json::from_slice(&out[..count as usize]).unwrap();
    assert_eq!(reply["status"], "ok");
    let ticket = &reply["ticket"];
    assert_eq!(
        request(json!({"op":"begin_apply","owner":owner,"ticket":ticket}))["status"],
        "ok"
    );
    let header = serde_json::to_vec(&json!({"op":"commit","owner":owner,"ticket":ticket})).unwrap();
    let count = unsafe {
        narwhal_object_registry_observe(
            header.as_ptr(),
            header.len(),
            data.as_ptr(),
            4,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(
        serde_json::from_slice::<Value>(&out[..count as usize]).unwrap()["code"],
        "observation_truncated"
    );
    let info = request(json!({"op":"info","owner":owner}));
    assert_eq!(info["authoritative"], false);
    assert_eq!(info["pending"], false);
    close(&owner);
}

#[test]
fn additive_abi_and_small_output_never_execute_mutation() {
    assert_eq!(narwhal_object_registry_abi(), 1);
    let a = request(json!({"op":"create","rows":[]}));
    let owner = &a["owner"];
    let input = serde_json::to_vec(&json!({"op":"close","owner":owner})).unwrap();
    let (n, out) = call(&input, 128);
    assert_eq!(
        serde_json::from_slice::<Value>(&out[..n as usize]).unwrap()["code"],
        "output_too_small"
    );
    assert_eq!(request(json!({"op":"info","owner":owner}))["status"], "ok");
    close(owner);
}

#[test]
fn malformed_protocol_has_no_valid_reply() {
    for input in [
        b"{".as_slice(),
        b"{\"op\":\"info\",\"owner\":1,\"extra\":1}",
        b"{\"op\":\"info\",\"owner\":true}",
        b"{\"op\":\"info\",\"owner\":1,\"owner\":2}",
        b"{\"op\":\"create\",\"rows\":[],\"op\":\"close\"}",
        b"\xff",
    ] {
        let (n, out) = call(input, 4096);
        assert_eq!(
            serde_json::from_slice::<Value>(&out[..n as usize]).unwrap()["status"],
            "error"
        );
    }
}

#[test]
fn descriptor_bounds_refuse_before_input_access() {
    let mut out = [0_u8; 4096];
    let input = [0_u8];
    let n = unsafe {
        narwhal_object_registry_json(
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
    assert_eq!(
        unsafe { narwhal_object_registry_json(std::ptr::null(), 0, std::ptr::null_mut(), 4096) },
        -1
    );
    assert_eq!(
        unsafe {
            narwhal_object_registry_json(input.as_ptr(), 1, out.as_mut_ptr(), 512 * 1024 * 1024 + 1)
        },
        -1
    );
}

#[test]
fn read_output_negotiation_is_repeatable_and_does_not_advance_revision() {
    let rows: Vec<Value> = (1..=80)
        .map(|n| {
            json!({"id":format!("00000000-0000-0000-0000-{n:012x}"),
        "name":"x".repeat(100),"display":null,"payload":n})
        })
        .collect();
    let a = request(json!({"op":"create","rows":rows}));
    let owner = &a["owner"];
    let input =
        serde_json::to_vec(&json!({"op":"rows","owner":owner,"offset":0,"limit":100})).unwrap();
    let (n, out) = call(&input, 4096);
    assert!(n > 4096);
    assert!(out.iter().all(|b| *b == 0xa5));
    let (used, out) = call(&input, n as usize);
    assert_eq!(used, n);
    let result: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(result["rows"], json!(rows));
    assert_eq!(result["revision"], 0);
    assert_eq!(request(json!({"op":"info","owner":owner}))["revision"], 0);
    close(owner);
}

#[test]
fn overlapping_input_output_is_supported() {
    let input = br#"{"op":"create","rows":[]}"#;
    let mut buffer = vec![0_u8; 4096];
    buffer[..input.len()].copy_from_slice(input);
    let n = unsafe {
        narwhal_object_registry_json(
            buffer.as_ptr(),
            input.len(),
            buffer.as_mut_ptr(),
            buffer.len(),
        )
    };
    let result: Value = serde_json::from_slice(&buffer[..n as usize]).unwrap();
    assert_eq!(result["status"], "ok");
    close(&result["owner"]);
}

fn row(i: u64, name: &str) -> Value {
    json!({
        "id": format!("00000000-0000-0000-0000-{i:012x}"),
        "name": name,
        "display": null,
        "payload": i,
    })
}

fn request_rows(owner: &Value, offset: u64, limit: u64) -> Value {
    let input = serde_json::to_vec(&json!({
        "op": "rows",
        "owner": owner,
        "offset": offset,
        "limit": limit,
    }))
    .unwrap();
    let (n, out) = call(&input, 4096);
    assert!(n > 0);
    let out = if n as usize > out.len() {
        let (retry, larger) = call(&input, n as usize);
        assert_eq!(retry, n);
        larger
    } else {
        out
    };
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

#[test]
fn queries_order_case_insensitive_find_name_and_noop_revision() {
    let r1 = row(1, "same");
    let r2 = row(2, "same");
    let owner = request(json!({"op": "create", "rows": [r2, r1]}))["owner"].clone();
    assert_eq!(request_rows(&owner, 0, 100)["rows"], json!([r2, r1]));
    assert_eq!(
        request(json!({"op": "find_name", "owner": owner, "name": "SAME"}))["id"],
        r2["id"]
    );
    assert_eq!(
        request(json!({"op": "get", "owner": owner, "id": r1["id"]}))["row"],
        r1
    );
    let noop = request(json!({
        "op": "prepare",
        "owner": owner,
        "revision": 0,
        "rows": [r2, r1],
        "rebuild": false,
    }));
    assert_eq!(noop["status"], "ok");
    assert_eq!(
        request(json!({"op": "begin_apply", "owner": owner, "ticket": noop["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "commit", "owner": owner, "ticket": noop["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "info", "owner": owner}))["revision"],
        0
    );
    let reorder = request(json!({
        "op": "prepare",
        "owner": owner,
        "revision": 0,
        "rows": [r1, r2],
        "rebuild": false,
    }));
    assert_eq!(reorder["status"], "ok");
    assert_eq!(
        request(json!({"op": "begin_apply", "owner": owner, "ticket": reorder["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "commit", "owner": owner, "ticket": reorder["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "info", "owner": owner}))["revision"],
        1
    );
    assert_eq!(request_rows(&owner, 0, 100)["rows"], json!([r1, r2]));
    close(&owner);
}

#[test]
fn batch_edits_replace_append_and_delete_over_abi() {
    let initial: Vec<Value> = (1..=2000).map(|i| row(i, "same")).collect();
    let owner = request(json!({"op": "create", "rows": initial}))["owner"].clone();
    let prep = request(json!({
        "op": "prepare_edits",
        "owner": owner,
        "revision": 0,
        "edits": [
            {"kind": "replace", "row": row(10, "new"), "append": true},
            {"kind": "delete", "id": row(12, "same")["id"]},
        ],
    }));
    assert_eq!(prep["status"], "ok");
    assert_eq!(
        request(json!({"op": "begin_apply", "owner": owner, "ticket": prep["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "commit", "owner": owner, "ticket": prep["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "info", "owner": owner}))["count"],
        1999
    );
    assert_eq!(
        request(json!({"op": "get", "owner": owner, "id": row(10, "new")["id"]}))["row"]["name"],
        "new"
    );
    let last_page = request_rows(&owner, 1998, 10);
    assert_eq!(last_page["rows"][0]["id"], row(10, "new")["id"]);
    close(&owner);
}

#[test]
fn prepare_abort_begin_apply_invalidate_and_rebuild_over_abi() {
    let r1 = row(1, "same");
    let owner = request(json!({"op": "create", "rows": [r1]}))["owner"].clone();
    let t = request(json!({
        "op": "prepare",
        "owner": owner,
        "revision": 0,
        "rows": [],
        "rebuild": false,
    }));
    assert_eq!(
        request(json!({"op": "abort", "owner": owner, "ticket": t["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(request_rows(&owner, 0, 10)["rows"], json!([r1]));
    let t = request(json!({
        "op": "prepare",
        "owner": owner,
        "revision": 0,
        "rows": [],
        "rebuild": false,
    }));
    assert_eq!(
        request(json!({"op": "begin_apply", "owner": owner, "ticket": t["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "abort", "owner": owner, "ticket": t["ticket"]}))["code"],
        "possibly_applied"
    );
    assert_eq!(
        request(json!({"op": "invalidate", "owner": owner}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "info", "owner": owner}))["authoritative"],
        false
    );
    assert_eq!(
        request(json!({"op": "rows", "owner": owner, "offset": 0, "limit": 10}))["code"],
        "authority_invalid"
    );
    let rebuild = request(json!({
        "op": "prepare",
        "owner": owner,
        "revision": request(json!({"op": "info", "owner": owner}))["revision"],
        "rows": [],
        "rebuild": true,
    }));
    assert_eq!(
        request(json!({"op": "begin_apply", "owner": owner, "ticket": rebuild["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "commit", "owner": owner, "ticket": rebuild["ticket"]}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "info", "owner": owner}))["authoritative"],
        true
    );
    assert_eq!(request_rows(&owner, 0, 10)["rows"], json!([]));
    close(&owner);
}

#[test]
fn snapshot_lifetimes_wrong_owner_and_release_over_abi() {
    let r1 = row(1, "same");
    let owner = request(json!({"op": "create", "rows": [r1]}))["owner"].clone();
    let other = request(json!({"op": "create", "rows": []}))["owner"].clone();
    let snap = request(json!({"op": "snapshot", "owner": owner}))["snapshot"].clone();
    assert_eq!(
        request(json!({
            "op": "prepare_restore",
            "owner": other,
            "revision": 0,
            "snapshot": snap,
        }))["code"],
        "invalid_snapshot"
    );
    let clear = request(json!({
        "op": "prepare",
        "owner": owner,
        "revision": 0,
        "rows": [],
        "rebuild": false,
    }));
    request(json!({"op": "begin_apply", "owner": owner, "ticket": clear["ticket"]}));
    request(json!({"op": "commit", "owner": owner, "ticket": clear["ticket"]}));
    let restore = request(json!({
        "op": "prepare_restore",
        "owner": owner,
        "revision": 1,
        "snapshot": snap,
    }));
    request(json!({"op": "begin_apply", "owner": owner, "ticket": restore["ticket"]}));
    request(json!({"op": "commit", "owner": owner, "ticket": restore["ticket"]}));
    assert_eq!(request_rows(&owner, 0, 10)["rows"], json!([r1]));
    assert_eq!(
        request(json!({"op": "release_snapshot", "owner": owner, "snapshot": snap}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({
            "op": "prepare_restore",
            "owner": owner,
            "revision": 2,
            "snapshot": snap,
        }))["code"],
        "invalid_snapshot"
    );
    close(&owner);
    close(&other);
}

#[test]
fn stale_revision_and_duplicate_uuid_do_not_mutate_over_abi() {
    let r1 = row(1, "same");
    let owner = request(json!({"op": "create", "rows": [r1]}))["owner"].clone();
    assert_eq!(
        request(json!({
            "op": "prepare",
            "owner": owner,
            "revision": 0,
            "rows": [r1, r1],
            "rebuild": false,
        }))["code"],
        "duplicate_uuid"
    );
    assert_eq!(
        request(json!({
            "op": "prepare",
            "owner": owner,
            "revision": 100,
            "rows": [],
            "rebuild": false,
        }))["code"],
        "stale_revision"
    );
    assert_eq!(request_rows(&owner, 0, 10)["rows"], json!([r1]));
    assert_eq!(
        request(json!({"op": "info", "owner": owner}))["revision"],
        0
    );
    close(&owner);
}

#[test]
fn isolate_remember_peek_pop_and_second_unisolate_over_abi() {
    let r1 = row(1, "A");
    let r2 = row(2, "B");
    let r3 = row(3, "C");
    let owner = request(json!({"op": "create", "rows": [r1, r2, r3]}))["owner"].clone();
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": owner})),
        json!({"status": "ok", "has_record": false, "ids": []})
    );
    assert_eq!(
        request(json!({"op": "isolate_pop", "owner": owner})),
        json!({"status": "ok", "has_record": false, "ids": []})
    );
    let id_b = r2["id"].as_str().unwrap();
    let id_c = r3["id"].as_str().unwrap();
    assert_eq!(
        request(json!({"op": "isolate_remember", "owner": owner, "ids": [id_c, id_b]})),
        json!({"status": "ok", "count": 2})
    );
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": owner})),
        json!({"status": "ok", "has_record": true, "ids": [id_b, id_c]})
    );
    assert_eq!(
        request(json!({"op": "isolate_pop", "owner": owner})),
        json!({"status": "ok", "has_record": true, "ids": [id_b, id_c]})
    );
    // Second Unisolate sees no remembered set.
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": owner})),
        json!({"status": "ok", "has_record": false, "ids": []})
    );
    assert_eq!(
        request(json!({"op": "isolate_pop", "owner": owner})),
        json!({"status": "ok", "has_record": false, "ids": []})
    );
    close(&owner);
}

#[test]
fn isolate_pop_capacity_negotiation_preserves_state_until_reply_fits() {
    let owner = request(json!({"op": "create", "rows": []}))["owner"].clone();
    // 140 UUIDs produce >5,400 bytes of JSON, exceeding MIN_OUTPUT_CAPACITY (4096).
    let ids: Vec<String> = (1u128..=140)
        .map(|n| format!("00000000-0000-4000-8000-{n:012x}"))
        .collect();
    assert_eq!(
        request(json!({"op": "isolate_remember", "owner": owner, "ids": ids})),
        json!({"status": "ok", "count": 140})
    );
    let pop_input = serde_json::to_vec(&json!({"op": "isolate_pop", "owner": owner})).unwrap();
    let mut small = vec![0u8; 4096];
    let required = unsafe {
        narwhal_object_registry_json(
            pop_input.as_ptr(),
            pop_input.len(),
            small.as_mut_ptr(),
            small.len(),
        )
    };
    assert!(required > 4096, "expected >4096 byte reply, got {required}");
    // Because the reply did not fit, the remembered set must still be intact.
    let peek_input = serde_json::to_vec(&json!({"op": "isolate_peek", "owner": owner})).unwrap();
    let mut peek_buf = vec![0u8; required as usize];
    let peek_n = unsafe {
        narwhal_object_registry_json(
            peek_input.as_ptr(),
            peek_input.len(),
            peek_buf.as_mut_ptr(),
            peek_buf.len(),
        )
    };
    assert_eq!(peek_n, required);
    let peek_reply: Value = serde_json::from_slice(&peek_buf[..peek_n as usize]).unwrap();
    assert_eq!(peek_reply["has_record"], true);
    assert_eq!(peek_reply["ids"].as_array().unwrap().len(), 140);
    let mut large = vec![0u8; required as usize];
    let written = unsafe {
        narwhal_object_registry_json(
            pop_input.as_ptr(),
            pop_input.len(),
            large.as_mut_ptr(),
            large.len(),
        )
    };
    assert_eq!(written, required);
    let reply: Value = serde_json::from_slice(&large[..written as usize]).unwrap();
    assert_eq!(reply["status"], "ok");
    assert_eq!(reply["has_record"], true);
    assert_eq!(reply["ids"].as_array().unwrap().len(), 140);
    // Now that the reply fit and was copied, the remembered set is cleared.
    assert_eq!(
        request(json!({"op": "isolate_pop", "owner": owner})),
        json!({"status": "ok", "has_record": false, "ids": []})
    );
    close(&owner);
}

#[test]
fn isolate_nested_unions_and_renaming_object_preserves_uuid() {
    let r1 = row(1, "A");
    let r2 = row(2, "B");
    let r3 = row(3, "C");
    let id_b = r2["id"].as_str().unwrap().to_string();
    let id_c = r3["id"].as_str().unwrap().to_string();
    let owner =
        request(json!({"op": "create", "rows": [r1.clone(), r2, r3.clone()]}))["owner"].clone();
    // Nested Isolate accumulates by set union.
    assert_eq!(
        request(json!({"op": "isolate_remember", "owner": owner, "ids": [id_c]})),
        json!({"status": "ok", "count": 1})
    );
    assert_eq!(
        request(json!({"op": "isolate_remember", "owner": owner, "ids": [id_b, id_c]})),
        json!({"status": "ok", "count": 2})
    );
    // Rename object B -> B_renamed while keeping its UUID.
    let mut r2_renamed = row(2, "B_renamed");
    r2_renamed["id"] = json!(id_b);
    let ticket = request(json!({
        "op": "prepare",
        "owner": owner,
        "revision": 0,
        "rows": [r1, r2_renamed, r3],
        "rebuild": false,
    }))["ticket"]
        .clone();
    assert_eq!(
        request(json!({"op": "begin_apply", "owner": owner, "ticket": ticket}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "commit", "owner": owner, "ticket": ticket}))["status"],
        "ok"
    );
    // Remembered set is keyed by UUID, so renaming B does not lose it.
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": owner})),
        json!({"status": "ok", "has_record": true, "ids": [id_b, id_c]})
    );
    assert_eq!(
        request(json!({"op": "get", "owner": owner, "id": id_b}))["row"]["name"],
        "B_renamed"
    );
    close(&owner);
}

#[test]
fn isolate_undo_and_redo_restore_remembered_set() {
    let r1 = row(1, "A");
    let r2 = row(2, "B");
    let id_b = r2["id"].as_str().unwrap().to_string();
    let owner = request(json!({"op": "create", "rows": [r1, r2]}))["owner"].clone();
    // Pre-Isolate snapshot has no remembered set.
    let before = request(json!({"op": "snapshot", "owner": owner}))["snapshot"].clone();
    assert_eq!(
        request(json!({"op": "isolate_remember", "owner": owner, "ids": [id_b]}))["status"],
        "ok"
    );
    // Post-Isolate snapshot captures the remembered set.
    let after = request(json!({"op": "snapshot", "owner": owner}))["snapshot"].clone();
    // Aborted restore leaves the remembered set intact.
    let aborted = request(json!({
        "op": "prepare_restore",
        "owner": owner,
        "revision": 0,
        "snapshot": before,
    }))["ticket"]
        .clone();
    assert_eq!(
        request(json!({"op": "abort", "owner": owner, "ticket": aborted}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": owner}))["has_record"],
        true
    );
    // Undo Isolate: commit restore to `before` clears the remembered set.
    let undo_ticket = request(json!({
        "op": "prepare_restore",
        "owner": owner,
        "revision": 0,
        "snapshot": before,
    }))["ticket"]
        .clone();
    assert_eq!(
        request(json!({"op": "begin_apply", "owner": owner, "ticket": undo_ticket}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "commit", "owner": owner, "ticket": undo_ticket}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": owner})),
        json!({"status": "ok", "has_record": false, "ids": []})
    );
    // Redo Isolate: commit restore to `after` restores the remembered set.
    let redo_ticket = request(json!({
        "op": "prepare_restore",
        "owner": owner,
        "revision": 0,
        "snapshot": after,
    }))["ticket"]
        .clone();
    assert_eq!(
        request(json!({"op": "begin_apply", "owner": owner, "ticket": redo_ticket}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "commit", "owner": owner, "ticket": redo_ticket}))["status"],
        "ok"
    );
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": owner})),
        json!({"status": "ok", "has_record": true, "ids": [id_b]})
    );
    // A fresh owner (as on reload) has no remembered set.
    let reloaded = request(json!({"op": "create", "rows": []}))["owner"].clone();
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": reloaded})),
        json!({"status": "ok", "has_record": false, "ids": []})
    );
    close(&reloaded);
    close(&owner);
}

#[test]
fn isolate_ffi_maybe_uninit_overlap_and_invalid_args() {
    use std::mem::MaybeUninit;

    let owner = request(json!({"op": "create", "rows": []}))["owner"].clone();
    let id = row(7, "G")["id"].as_str().unwrap().to_string();

    // 1. MaybeUninit uninitialized output buffers for all isolate ops.
    for payload in [
        json!({"op": "isolate_remember", "owner": owner, "ids": [id]}),
        json!({"op": "isolate_peek", "owner": owner}),
        json!({"op": "isolate_pop", "owner": owner}),
    ] {
        let input = serde_json::to_vec(&payload).unwrap();
        let mut out = MaybeUninit::<[u8; 4096]>::uninit();
        let written = unsafe {
            narwhal_object_registry_json(
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr().cast::<u8>(),
                4096,
            )
        };
        assert!((1..=4096).contains(&written));
        let slice =
            unsafe { std::slice::from_raw_parts(out.as_ptr().cast::<u8>(), written as usize) };
        let reply: Value = serde_json::from_slice(slice).unwrap();
        assert_eq!(reply["status"], "ok");
    }

    // 2. Pointer overlap (input and output share the same buffer).
    for payload in [
        json!({"op": "isolate_remember", "owner": owner, "ids": [id]}),
        json!({"op": "isolate_peek", "owner": owner}),
        json!({"op": "isolate_pop", "owner": owner}),
    ] {
        let input = serde_json::to_vec(&payload).unwrap();
        let mut buf = vec![0u8; 4096];
        buf[..input.len()].copy_from_slice(&input);
        let written = unsafe {
            narwhal_object_registry_json(buf.as_ptr(), input.len(), buf.as_mut_ptr(), buf.len())
        };
        assert!((1..=4096).contains(&written));
        let reply: Value = serde_json::from_slice(&buf[..written as usize]).unwrap();
        assert_eq!(reply["status"], "ok");
    }

    // 3. Invalid arguments: undersized buffer refuses without mutating, invalid UUID, unknown owner, null pointers.
    let remember_bytes =
        serde_json::to_vec(&json!({"op": "isolate_remember", "owner": owner, "ids": [id]}))
            .unwrap();
    let mut small = [0u8; 128];
    let n = unsafe {
        narwhal_object_registry_json(
            remember_bytes.as_ptr(),
            remember_bytes.len(),
            small.as_mut_ptr(),
            small.len(),
        )
    };
    assert!((1..=128).contains(&n));
    assert_eq!(
        serde_json::from_slice::<Value>(&small[..n as usize]).unwrap()["code"],
        "output_too_small"
    );
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": owner}))["has_record"],
        false
    );
    assert_eq!(
        request(json!({"op": "isolate_remember", "owner": owner, "ids": ["not-a-uuid"]}))["code"],
        "invalid_uuid"
    );
    assert_eq!(
        request(json!({"op": "isolate_peek", "owner": 999_999}))["code"],
        "invalid_owner"
    );
    assert_eq!(
        unsafe {
            narwhal_object_registry_json(
                remember_bytes.as_ptr(),
                remember_bytes.len(),
                std::ptr::null_mut(),
                4096,
            )
        },
        -1
    );
    let mut out = [0u8; 4096];
    let null_n =
        unsafe { narwhal_object_registry_json(std::ptr::null(), 0, out.as_mut_ptr(), out.len()) };
    assert_eq!(
        serde_json::from_slice::<Value>(&out[..null_n as usize]).unwrap()["code"],
        "null_input"
    );

    close(&owner);
}
