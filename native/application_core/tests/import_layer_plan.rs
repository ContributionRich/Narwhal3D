//! #683 operation-local import layer resolution and insertion plans.
//! Expected values below are derived from fixture literals and an independent
//! decoder built directly from the task-local C header offsets.

use narwhal_application_core::import_layer_plan::*;
use std::collections::HashMap;
use std::mem::{MaybeUninit, size_of};
use std::ptr::{null, null_mut};
use std::thread;

const SENTINEL: u64 = 0xDEAD_BEEF_CAFE_BABEu64;

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn encode_existing(records: &[(u32, [u8; 16], bool, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    for &(index, uuid, has_uuid, name) in records {
        let rec_size = (40 + name.len()) as u32;
        push_u32(&mut buf, 1);
        push_u32(&mut buf, rec_size);
        push_u32(&mut buf, index);
        push_u32(&mut buf, u32::from(has_uuid));
        buf.extend_from_slice(&uuid);
        push_u64(&mut buf, name.len() as u64);
        buf.extend_from_slice(name);
    }
    buf
}

fn encode_requests(records: &[([u8; 4], &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    for &(rgba, name) in records {
        let rec_size = (24 + name.len()) as u32;
        push_u32(&mut buf, 1);
        push_u32(&mut buf, rec_size);
        buf.extend_from_slice(&rgba);
        push_u32(&mut buf, 0);
        push_u64(&mut buf, name.len() as u64);
        buf.extend_from_slice(name);
    }
    buf
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedCreate {
    target_index: u32,
    create_token: u64,
    color_rgba: [u8; 4],
    name: String,
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedResolve {
    kind: u32,
    resolved_index: u32,
    create_token: u64,
    request_ordinal: u64,
    uuid: [u8; 16],
}

#[derive(Debug, PartialEq, Eq)]
struct DecodedPlan {
    token: u64,
    initial_next_index: u32,
    final_next_index: u32,
    creates: Vec<DecodedCreate>,
    resolves: Vec<DecodedResolve>,
}

/// Independent decoder using literal byte offsets from `narwhal_import_layer_plan.h`.
fn decode_plan(bytes: &[u8]) -> DecodedPlan {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());

    assert!(bytes.len() >= 40, "plan header truncated");
    assert_eq!(u32_at(0), 1, "header abi_version");
    assert_eq!(u32_at(4), 40, "header record_size");
    let token = u64_at(8);
    let initial_next_index = u32_at(16);
    let final_next_index = u32_at(20);
    let create_count = u64_at(24);
    let resolve_count = u64_at(32);

    let mut at = 40usize;
    let mut creates = Vec::with_capacity(create_count as usize);
    for _ in 0..create_count {
        assert_eq!(u32_at(at), 1, "create abi_version");
        let rec_size = u32_at(at + 4) as usize;
        assert_eq!(u32_at(at + 8), 1, "create kind");
        let target_index = u32_at(at + 12);
        let create_token = u64_at(at + 16);
        let color_rgba: [u8; 4] = bytes[at + 24..at + 28].try_into().unwrap();
        assert_eq!(u32_at(at + 28), 0, "create flags");
        let name_len = u64_at(at + 32) as usize;
        assert_eq!(rec_size, 40 + name_len, "create record_size");
        let name = std::str::from_utf8(&bytes[at + 40..at + 40 + name_len])
            .unwrap()
            .to_owned();
        creates.push(DecodedCreate {
            target_index,
            create_token,
            color_rgba,
            name,
        });
        at += rec_size;
    }

    let mut resolves = Vec::with_capacity(resolve_count as usize);
    for _ in 0..resolve_count {
        assert_eq!(u32_at(at), 1, "resolve abi_version");
        assert_eq!(u32_at(at + 4), 48, "resolve record_size");
        let kind = u32_at(at + 8);
        assert!(kind == 2 || kind == 3, "resolve kind {kind}");
        let resolved_index = u32_at(at + 12);
        let create_token = u64_at(at + 16);
        let request_ordinal = u64_at(at + 24);
        let uuid: [u8; 16] = bytes[at + 32..at + 48].try_into().unwrap();
        resolves.push(DecodedResolve {
            kind,
            resolved_index,
            create_token,
            request_ordinal,
            uuid,
        });
        at += 48;
    }
    assert_eq!(at, bytes.len(), "records must consume exact plan bytes");
    DecodedPlan {
        token,
        initial_next_index,
        final_next_index,
        creates,
        resolves,
    }
}

fn prepare_ok(
    next_index: u32,
    existing_records: &[(u32, [u8; 16], bool, &[u8])],
    request_records: &[([u8; 4], &[u8])],
) -> u64 {
    assert_eq!(size_of::<ImportLayerPlanPrepareV1>(), 64);
    let existing = encode_existing(existing_records);
    let requests = encode_requests(request_records);
    let req = ImportLayerPlanPrepareV1 {
        abi_version: 1,
        record_size: 64,
        next_index,
        flags: 0,
        existing_layers: if existing.is_empty() {
            null()
        } else {
            existing.as_ptr()
        },
        existing_count: existing_records.len() as u64,
        existing_byte_len: existing.len() as u64,
        requests: if requests.is_empty() {
            null()
        } else {
            requests.as_ptr()
        },
        request_count: request_records.len() as u64,
        request_byte_len: requests.len() as u64,
    };
    let mut token = SENTINEL;
    let status = unsafe { narwhal_import_layer_plan_prepare_v1(&req, &mut token) };
    assert_eq!(status, OK);
    assert_ne!(token, SENTINEL);
    assert_ne!(token, 0);
    token
}

fn read_all(token: u64) -> Vec<u8> {
    let required = unsafe { narwhal_import_layer_plan_read_v1(token, null_mut(), 0) };
    assert!(required >= 40, "unexpected query size {required}");
    let mut out = vec![0u8; required as usize];
    let got = unsafe { narwhal_import_layer_plan_read_v1(token, out.as_mut_ptr(), out.len()) };
    assert_eq!(got, required);
    out
}

#[test]
fn literal_duplicate_existing_and_first_seen_create_plan_with_follow_up() {
    assert_eq!(narwhal_import_layer_plan_abi(), 1);
    let uuid_a0 = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xA0];
    let uuid_a2 = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xA2];
    let uuid_b3 = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xB3];

    let color_b1 = [11u8, 22, 33, 255];
    let color_a = [200u8, 200, 200, 255];
    let color_b2 = [99u8, 88, 77, 255];
    let color_c = [44u8, 55, 66, 255];

    // Existing 0:A, 2:A; next index 3; requests B, A, B, C
    let token = prepare_ok(
        3,
        &[(0, uuid_a0, true, b"A"), (2, uuid_a2, true, b"A")],
        &[
            (color_b1, b"B"),
            (color_a, b"A"),
            (color_b2, b"B"),
            (color_c, b"C"),
        ],
    );
    let bytes = read_all(token);
    let plan = decode_plan(&bytes);
    assert_eq!(plan.token, token);
    assert_eq!(plan.initial_next_index, 3);
    assert_eq!(plan.final_next_index, 5);

    // Creates: only B (at 3, first B color) and C (at 4).
    assert_eq!(
        plan.creates,
        vec![
            DecodedCreate {
                target_index: 3,
                create_token: 1,
                color_rgba: color_b1,
                name: "B".into(),
            },
            DecodedCreate {
                target_index: 4,
                create_token: 2,
                color_rgba: color_c,
                name: "C".into(),
            },
        ]
    );

    // Resolutions: createB3, existing0, createB3, createC4.
    assert_eq!(
        plan.resolves,
        vec![
            DecodedResolve {
                kind: 3,
                resolved_index: 3,
                create_token: 1,
                request_ordinal: 0,
                uuid: [0; 16],
            },
            DecodedResolve {
                kind: 2,
                resolved_index: 0,
                create_token: 0,
                request_ordinal: 1,
                uuid: uuid_a0,
            },
            DecodedResolve {
                kind: 3,
                resolved_index: 3,
                create_token: 1,
                request_ordinal: 2,
                uuid: [0; 16],
            },
            DecodedResolve {
                kind: 3,
                resolved_index: 4,
                create_token: 2,
                request_ordinal: 3,
                uuid: [0; 16],
            },
        ]
    );

    // Apply creates into a private layer table fixture and verify later operation seeing B3 emits no create.
    let mut table: HashMap<u32, (String, [u8; 4], [u8; 16])> = HashMap::new();
    table.insert(0, ("A".into(), [0, 0, 0, 255], uuid_a0));
    table.insert(2, ("A".into(), [0, 0, 0, 255], uuid_a2));
    for c in &plan.creates {
        let assigned_uuid = if c.name == "B" {
            uuid_b3
        } else {
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xC4]
        };
        assert!(
            table
                .insert(
                    c.target_index,
                    (c.name.clone(), c.color_rgba, assigned_uuid)
                )
                .is_none()
        );
    }
    assert_eq!(unsafe { narwhal_import_layer_plan_release_v1(token) }, OK);

    // Later operation seeing B3 from the updated fixture table emits zero creates and resolves B -> existing 3.
    let mut existing_from_table: Vec<(u32, [u8; 16], bool, &[u8])> = table
        .iter()
        .map(|(&idx, (name, _color, uuid))| (idx, *uuid, true, name.as_bytes()))
        .collect();
    existing_from_table.sort_by_key(|&(idx, ..)| idx);
    let token2 = prepare_ok(5, &existing_from_table, &[(color_b2, b"B")]);
    let plan2 = decode_plan(&read_all(token2));
    assert_eq!(plan2.initial_next_index, 5);
    assert_eq!(plan2.final_next_index, 5);
    assert!(
        plan2.creates.is_empty(),
        "later operation seeing B3 must emit no create"
    );
    assert_eq!(
        plan2.resolves,
        vec![DecodedResolve {
            kind: 2,
            resolved_index: 3,
            create_token: 0,
            request_ordinal: 0,
            uuid: uuid_b3,
        }]
    );
    assert_eq!(unsafe { narwhal_import_layer_plan_release_v1(token2) }, OK);
}

#[test]
fn case_sensitive_and_utf8_layer_names_preserved() {
    let uuid_cap = [1u8; 16];
    let uuid_low = [2u8; 16];
    let uuid_utf = [3u8; 16];
    let token = prepare_ok(
        3,
        &[
            (0, uuid_cap, true, "Cut".as_bytes()),
            (1, uuid_low, true, "cut".as_bytes()),
            (2, uuid_utf, true, "Étage_1".as_bytes()),
        ],
        &[
            ([255, 0, 0, 255], "CUT".as_bytes()),
            ([0, 255, 0, 255], "cut".as_bytes()),
            ([0, 0, 255, 255], "Cut".as_bytes()),
            ([10, 20, 30, 255], "Étage_1".as_bytes()),
            ([40, 50, 60, 255], "étage_1".as_bytes()),
        ],
    );
    let plan = decode_plan(&read_all(token));
    assert_eq!(plan.final_next_index, 5);
    assert_eq!(
        plan.creates,
        vec![
            DecodedCreate {
                target_index: 3,
                create_token: 1,
                color_rgba: [255, 0, 0, 255],
                name: "CUT".into(),
            },
            DecodedCreate {
                target_index: 4,
                create_token: 2,
                color_rgba: [40, 50, 60, 255],
                name: "étage_1".into(),
            },
        ]
    );
    assert_eq!(plan.resolves[0].kind, 3);
    assert_eq!(plan.resolves[0].resolved_index, 3);
    assert_eq!(
        (
            plan.resolves[1].kind,
            plan.resolves[1].resolved_index,
            plan.resolves[1].uuid
        ),
        (2, 1, uuid_low)
    );
    assert_eq!(
        (
            plan.resolves[2].kind,
            plan.resolves[2].resolved_index,
            plan.resolves[2].uuid
        ),
        (2, 0, uuid_cap)
    );
    assert_eq!(
        (
            plan.resolves[3].kind,
            plan.resolves[3].resolved_index,
            plan.resolves[3].uuid
        ),
        (2, 2, uuid_utf)
    );
    assert_eq!(plan.resolves[4].kind, 3);
    assert_eq!(plan.resolves[4].resolved_index, 4);
    assert_eq!(unsafe { narwhal_import_layer_plan_release_v1(token) }, OK);
}

#[test]
fn empty_plan_and_zero_existing_tables_succeed() {
    let empty_tok = prepare_ok(0, &[], &[]);
    let empty_plan = decode_plan(&read_all(empty_tok));
    assert_eq!(empty_plan.initial_next_index, 0);
    assert_eq!(empty_plan.final_next_index, 0);
    assert!(empty_plan.creates.is_empty());
    assert!(empty_plan.resolves.is_empty());
    assert_eq!(
        unsafe { narwhal_import_layer_plan_release_v1(empty_tok) },
        OK
    );

    let fresh_tok = prepare_ok(
        0,
        &[],
        &[([1, 2, 3, 255], b"Default"), ([4, 5, 6, 255], b"New")],
    );
    let fresh_plan = decode_plan(&read_all(fresh_tok));
    assert_eq!(fresh_plan.final_next_index, 2);
    assert_eq!(fresh_plan.creates.len(), 2);
    assert_eq!(fresh_plan.creates[0].target_index, 0);
    assert_eq!(fresh_plan.creates[1].target_index, 1);
    assert_eq!(
        unsafe { narwhal_import_layer_plan_release_v1(fresh_tok) },
        OK
    );
}

#[test]
fn capacity_no_write_maybe_uninit_and_stale_release_controls() {
    // Prepare using uninitialized MaybeUninit<u64> token output.
    let existing = encode_existing(&[(0, [0; 16], false, b"Default")]);
    let requests = encode_requests(&[([9, 8, 7, 255], b"Added")]);
    let req = ImportLayerPlanPrepareV1 {
        abi_version: 1,
        record_size: 64,
        next_index: 1,
        flags: 0,
        existing_layers: existing.as_ptr(),
        existing_count: 1,
        existing_byte_len: existing.len() as u64,
        requests: requests.as_ptr(),
        request_count: 1,
        request_byte_len: requests.len() as u64,
    };
    let mut token_slot = MaybeUninit::<u64>::uninit();
    assert_eq!(
        unsafe { narwhal_import_layer_plan_prepare_v1(&req, token_slot.as_mut_ptr()) },
        OK
    );
    let token = unsafe { token_slot.assume_init() };
    assert_ne!(token, 0);

    // Drop inputs immediately; prepared plan must not borrow caller buffers.
    drop(existing);
    drop(requests);

    // Length query (NULL, 0).
    let required = unsafe { narwhal_import_layer_plan_read_v1(token, null_mut(), 0) };
    assert!(required > 40);

    // Insufficient capacity leaves caller sentinel untouched.
    let mut short = vec![0xA5u8; (required as usize) - 1];
    let got_short =
        unsafe { narwhal_import_layer_plan_read_v1(token, short.as_mut_ptr(), short.len()) };
    assert_eq!(got_short, required);
    assert!(
        short.iter().all(|&b| b == 0xA5),
        "short read touched output bytes"
    );

    // Uninitialized MaybeUninit<[u8]> CAPACITY test (short) and OK test (exact).
    let mut uninit_short = vec![MaybeUninit::<u8>::uninit(); (required as usize) - 1];
    assert_eq!(
        unsafe {
            narwhal_import_layer_plan_read_v1(
                token,
                uninit_short.as_mut_ptr().cast::<u8>(),
                uninit_short.len(),
            )
        },
        required
    );

    // Larger-than-required capacity writes only `required` bytes and leaves tail untouched.
    let mut large = vec![0x5Au8; (required as usize) + 16];
    let got_large =
        unsafe { narwhal_import_layer_plan_read_v1(token, large.as_mut_ptr(), large.len()) };
    assert_eq!(got_large, required);
    assert!(large[required as usize..].iter().all(|&b| b == 0x5A));

    let mut uninit_exact = vec![MaybeUninit::<u8>::uninit(); required as usize];
    assert_eq!(
        unsafe {
            narwhal_import_layer_plan_read_v1(
                token,
                uninit_exact.as_mut_ptr().cast::<u8>(),
                uninit_exact.len(),
            )
        },
        required
    );
    let initialized: Vec<u8> = uninit_exact
        .into_iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let plan = decode_plan(&initialized);
    assert_eq!(plan.creates[0].name, "Added");
    assert_eq!(plan.creates[0].target_index, 1);

    // Invalid output descriptors on read_v1.
    assert_eq!(
        unsafe { narwhal_import_layer_plan_read_v1(token, null_mut(), 8) },
        -(INVALID as i64)
    );
    assert_eq!(
        unsafe {
            narwhal_import_layer_plan_read_v1(token, short.as_mut_ptr(), isize::MAX as usize + 1)
        },
        -(INVALID as i64)
    );

    // Release and verify stale controls.
    assert_eq!(unsafe { narwhal_import_layer_plan_release_v1(token) }, OK);
    assert_eq!(
        unsafe { narwhal_import_layer_plan_release_v1(token) },
        ABSENT
    );
    assert_eq!(
        unsafe { narwhal_import_layer_plan_read_v1(token, null_mut(), 0) },
        -(ABSENT as i64)
    );
    assert_eq!(unsafe { narwhal_import_layer_plan_release_v1(0) }, ABSENT);
    assert_eq!(
        unsafe { narwhal_import_layer_plan_read_v1(0, null_mut(), 0) },
        -(ABSENT as i64)
    );
    assert_eq!(
        unsafe { narwhal_import_layer_plan_read_v1(u64::MAX, null_mut(), 0) },
        -(ABSENT as i64)
    );
}

#[repr(align(8))]
struct Aligned64([u8; 80]);

#[test]
fn malformed_abi_pointers_aliasing_and_validation_leave_token_untouched() {
    let valid_existing = encode_existing(&[(0, [0; 16], false, b"A")]);
    let valid_requests = encode_requests(&[([1, 2, 3, 255], b"B")]);

    let make_req = || ImportLayerPlanPrepareV1 {
        abi_version: 1,
        record_size: 64,
        next_index: 1,
        flags: 0,
        existing_layers: valid_existing.as_ptr(),
        existing_count: 1,
        existing_byte_len: valid_existing.len() as u64,
        requests: valid_requests.as_ptr(),
        request_count: 1,
        request_byte_len: valid_requests.len() as u64,
    };

    // Null request / null token.
    let mut token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_import_layer_plan_prepare_v1(null(), &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL);
    let r = make_req();
    assert_eq!(
        unsafe { narwhal_import_layer_plan_prepare_v1(&r, null_mut()) },
        INVALID
    );

    // Misaligned request pointer.
    let mut req_buf = Aligned64([0u8; 80]);
    unsafe {
        std::ptr::write_unaligned(
            req_buf
                .0
                .as_mut_ptr()
                .add(1)
                .cast::<ImportLayerPlanPrepareV1>(),
            make_req(),
        );
    }
    let mut token = SENTINEL;
    assert_eq!(
        unsafe {
            narwhal_import_layer_plan_prepare_v1(
                req_buf.0.as_ptr().add(1).cast::<ImportLayerPlanPrepareV1>(),
                &mut token,
            )
        },
        INVALID
    );
    assert_eq!(token, SENTINEL);

    // Misaligned token output pointer (sentinel untouched).
    let mut out_buf = Aligned64([0u8; 80]);
    unsafe {
        std::ptr::copy_nonoverlapping(
            SENTINEL.to_le_bytes().as_ptr(),
            out_buf.0.as_mut_ptr().add(1),
            8,
        );
    }
    assert_eq!(
        unsafe {
            narwhal_import_layer_plan_prepare_v1(&r, out_buf.0.as_mut_ptr().add(1).cast::<u64>())
        },
        INVALID
    );
    assert_eq!(
        unsafe { std::ptr::read_unaligned(out_buf.0.as_ptr().add(1).cast::<u64>()) },
        SENTINEL
    );

    // Token aliasing request struct, existing buffer, or requests buffer.
    let mut aliased_req = make_req();
    let req_alias_tok = (&mut aliased_req as *mut ImportLayerPlanPrepareV1).cast::<u64>();
    assert_eq!(
        unsafe { narwhal_import_layer_plan_prepare_v1(&aliased_req, req_alias_tok) },
        INVALID
    );
    assert_eq!(aliased_req.abi_version, 1);

    let alias_existing = encode_existing(&[(0, [0; 16], false, b"A")]);
    // Pad to 8-byte alignment and place token pointer inside existing buffer.
    let mut aligned_ex = [0u64; 8];
    unsafe {
        std::ptr::copy_nonoverlapping(
            alias_existing.as_ptr(),
            aligned_ex.as_mut_ptr().cast::<u8>(),
            alias_existing.len(),
        );
    }
    let req_ex_alias = ImportLayerPlanPrepareV1 {
        existing_layers: aligned_ex.as_ptr().cast::<u8>(),
        existing_byte_len: alias_existing.len() as u64,
        ..make_req()
    };
    let ex_snapshot = aligned_ex;
    assert_eq!(
        unsafe { narwhal_import_layer_plan_prepare_v1(&req_ex_alias, aligned_ex.as_mut_ptr()) },
        INVALID
    );
    assert_eq!(aligned_ex, ex_snapshot);

    let mut aligned_rq = [0u64; 8];
    unsafe {
        std::ptr::copy_nonoverlapping(
            valid_requests.as_ptr(),
            aligned_rq.as_mut_ptr().cast::<u8>(),
            valid_requests.len(),
        );
    }
    let req_rq_alias = ImportLayerPlanPrepareV1 {
        requests: aligned_rq.as_ptr().cast::<u8>(),
        request_byte_len: valid_requests.len() as u64,
        ..make_req()
    };
    let rq_snapshot = aligned_rq;
    assert_eq!(
        unsafe { narwhal_import_layer_plan_prepare_v1(&req_rq_alias, aligned_rq.as_mut_ptr()) },
        INVALID
    );
    assert_eq!(aligned_rq, rq_snapshot);

    // Address-space wrapping span refused without dereference.
    let wrap_req = ImportLayerPlanPrepareV1 {
        existing_layers: usize::MAX as *const u8,
        existing_count: 1,
        existing_byte_len: 40,
        ..make_req()
    };
    let mut token = SENTINEL;
    assert_eq!(
        unsafe { narwhal_import_layer_plan_prepare_v1(&wrap_req, &mut token) },
        INVALID
    );
    assert_eq!(token, SENTINEL);

    // Semantic and framing validation failures.
    let check_refusal = |mut req: ImportLayerPlanPrepareV1, expected: i32, label: &str| {
        let mut tok = SENTINEL;
        if req.existing_byte_len == 0 && req.existing_layers.is_null() {
            // Keep null explicitly when probing 0-len null.
        }
        let status = unsafe { narwhal_import_layer_plan_prepare_v1(&req, &mut tok) };
        assert_eq!(status, expected, "{label}");
        assert_eq!(tok, SENTINEL, "{label}: wrote token on refusal");
        req.abi_version = 1;
        let _ = req;
    };

    check_refusal(
        ImportLayerPlanPrepareV1 {
            abi_version: 2,
            ..make_req()
        },
        INVALID,
        "bad abi",
    );
    check_refusal(
        ImportLayerPlanPrepareV1 {
            record_size: 63,
            ..make_req()
        },
        INVALID,
        "bad record_size",
    );
    check_refusal(
        ImportLayerPlanPrepareV1 {
            flags: 1,
            ..make_req()
        },
        INVALID,
        "nonzero flags",
    );
    check_refusal(
        ImportLayerPlanPrepareV1 {
            existing_count: 0,
            existing_byte_len: 4,
            ..make_req()
        },
        INVALID,
        "count 0 nonzero bytes",
    );
    check_refusal(
        ImportLayerPlanPrepareV1 {
            existing_count: u64::MAX / 40 + 1,
            existing_byte_len: 0,
            ..make_req()
        },
        LIMIT,
        "count overflow",
    );
    check_refusal(
        ImportLayerPlanPrepareV1 {
            existing_count: MAX_EXISTING_LAYERS + 1,
            existing_byte_len: 40,
            ..make_req()
        },
        LIMIT,
        "existing count limit",
    );
    check_refusal(
        ImportLayerPlanPrepareV1 {
            request_count: MAX_REQUESTS + 1,
            request_byte_len: 24,
            ..make_req()
        },
        LIMIT,
        "request count limit",
    );

    // Existing record errors: index >= next_index, duplicate index, bad UUID flag, bad UTF-8, NUL, trailing bytes.
    let bad_ex_idx = encode_existing(&[(1, [0; 16], false, b"A")]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            next_index: 1,
            existing_layers: bad_ex_idx.as_ptr(),
            existing_count: 1,
            existing_byte_len: bad_ex_idx.len() as u64,
            ..make_req()
        },
        INVALID,
        "existing index >= next_index",
    );

    let dup_ex_idx = encode_existing(&[(0, [0; 16], false, b"A"), (0, [0; 16], false, b"B")]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            next_index: 2,
            existing_layers: dup_ex_idx.as_ptr(),
            existing_count: 2,
            existing_byte_len: dup_ex_idx.len() as u64,
            ..make_req()
        },
        INVALID,
        "duplicate existing index",
    );

    let nil_uuid_flagged = encode_existing(&[(0, [0; 16], true, b"A")]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            existing_layers: nil_uuid_flagged.as_ptr(),
            existing_count: 1,
            existing_byte_len: nil_uuid_flagged.len() as u64,
            ..make_req()
        },
        INVALID,
        "HAS_UUID with nil uuid",
    );

    let bad_utf8_ex = encode_existing(&[(0, [0; 16], false, &[0xFF, 0xFE])]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            existing_layers: bad_utf8_ex.as_ptr(),
            existing_count: 1,
            existing_byte_len: bad_utf8_ex.len() as u64,
            ..make_req()
        },
        INVALID,
        "invalid UTF-8 existing name",
    );

    let nul_ex = encode_existing(&[(0, [0; 16], false, b"A\0B")]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            existing_layers: nul_ex.as_ptr(),
            existing_count: 1,
            existing_byte_len: nul_ex.len() as u64,
            ..make_req()
        },
        INVALID,
        "NUL in existing name",
    );

    let mut trailing_ex = encode_existing(&[(0, [0; 16], false, b"A")]);
    trailing_ex.push(0);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            existing_layers: trailing_ex.as_ptr(),
            existing_count: 1,
            existing_byte_len: trailing_ex.len() as u64,
            ..make_req()
        },
        INVALID,
        "trailing existing bytes",
    );

    // Request record errors: empty name, bad UTF-8, NUL, oversized name, next_index u32 overflow.
    let empty_req = encode_requests(&[([1, 2, 3, 255], b"")]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            requests: empty_req.as_ptr(),
            request_count: 1,
            request_byte_len: empty_req.len() as u64,
            ..make_req()
        },
        INVALID,
        "empty request name",
    );

    let bad_utf8_req = encode_requests(&[([1, 2, 3, 255], &[0x80])]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            requests: bad_utf8_req.as_ptr(),
            request_count: 1,
            request_byte_len: bad_utf8_req.len() as u64,
            ..make_req()
        },
        INVALID,
        "invalid UTF-8 request name",
    );

    let nul_req = encode_requests(&[([1, 2, 3, 255], b"X\0Y")]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            requests: nul_req.as_ptr(),
            request_count: 1,
            request_byte_len: nul_req.len() as u64,
            ..make_req()
        },
        INVALID,
        "NUL in request name",
    );

    let huge_name = vec![b'a'; MAX_NAME_BYTES + 1];
    let huge_req = encode_requests(&[([1, 2, 3, 255], &huge_name)]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            requests: huge_req.as_ptr(),
            request_count: 1,
            request_byte_len: huge_req.len() as u64,
            ..make_req()
        },
        LIMIT,
        "name exceeding MAX_NAME_BYTES",
    );

    let two_new = encode_requests(&[([1, 2, 3, 255], b"New1"), ([4, 5, 6, 255], b"New2")]);
    check_refusal(
        ImportLayerPlanPrepareV1 {
            next_index: u32::MAX,
            requests: two_new.as_ptr(),
            request_count: 2,
            request_byte_len: two_new.len() as u64,
            ..make_req()
        },
        LIMIT,
        "next_index u32 overflow",
    );
}

#[test]
fn concurrent_plan_prepare_read_release_remains_isolated() {
    let mut handles = Vec::new();
    for tid in 0..8u32 {
        handles.push(thread::spawn(move || {
            for round in 0..25u32 {
                let layer_name = format!("Layer_{tid}_{round}");
                let tok = prepare_ok(
                    1,
                    &[(0, [0; 16], false, b"Default")],
                    &[
                        ([tid as u8, round as u8, 128, 255], layer_name.as_bytes()),
                        ([0, 0, 0, 255], b"Default"),
                    ],
                );
                let plan = decode_plan(&read_all(tok));
                assert_eq!(plan.creates.len(), 1);
                assert_eq!(plan.creates[0].name, layer_name);
                assert_eq!(plan.creates[0].target_index, 1);
                assert_eq!(plan.resolves[0].kind, 3);
                assert_eq!(plan.resolves[1].kind, 2);
                assert_eq!(plan.resolves[1].resolved_index, 0);
                assert_eq!(unsafe { narwhal_import_layer_plan_release_v1(tok) }, OK);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}
