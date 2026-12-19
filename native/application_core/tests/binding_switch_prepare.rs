// SPDX-License-Identifier: GPL-3.0-or-later
//! #662 private binding-candidate preparation, sealing, and rollback acceptance.
//! Expected values come from fixture literals and independent store/decoder
//! reads, never the tested producer's own claims. Active `Store` bindings must
//! remain untouched across prepare, seal, inspect, abort, release, and close.

use narwhal_application_core::binding_switch_prepare::*;
use narwhal_application_core::master_store::*;
use narwhal_application_core::{narwhal_history_abi, narwhal_history_json};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::ptr::{null, null_mut};
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

struct TestScope {
    tx_tokens: Vec<u64>,
    lease_tokens: Vec<u64>,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl TestScope {
    fn new() -> Self {
        let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(narwhal_binding_switch_prepare_close_v1(), OK);
        assert_eq!(narwhal_binding_switch_prepare_reopen_v1(), OK);
        Self {
            tx_tokens: Vec::new(),
            lease_tokens: Vec::new(),
            _guard: guard,
        }
    }

    fn track_tx(&mut self, token: u64) -> u64 {
        self.tx_tokens.push(token);
        token
    }

    fn track_lease(&mut self, lease_token: u64) -> u64 {
        self.lease_tokens.push(lease_token);
        lease_token
    }
}

impl Drop for TestScope {
    fn drop(&mut self) {
        for lease in self.lease_tokens.drain(..) {
            let _ = narwhal_binding_switch_prepare_inspect_lease_release_v1(lease);
        }
        for tx in self.tx_tokens.drain(..) {
            let _ = narwhal_binding_switch_prepare_release_v1(tx);
        }
        let _ = narwhal_binding_switch_prepare_close_v1();
        let _ = narwhal_binding_switch_prepare_reopen_v1();
    }
}

const A: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const B: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const OLD_BYTES: &[u8] = &[7];
const NEW_BYTES: &[u8] = &[8];
const SENTINEL: u64 = 0xDEAD_BEEF_CAFE_BABEu64;

fn history_call(v: Value) -> Value {
    let input = serde_json::to_vec(&v).unwrap();
    let mut out = vec![0u8; 4096];
    // SAFETY: valid input/output buffers of stated lengths.
    let n = unsafe { narwhal_history_json(input.as_ptr(), input.len(), out.as_mut_ptr(), 4096) };
    assert!(n > 0, "{v}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn history_ok(v: Value) -> Value {
    let r = history_call(v);
    assert_eq!(r["status"], "ok", "{r}");
    r
}

fn put(key: &str, data: &[u8]) -> u64 {
    let (mut generation, mut sha) = (0u64, [0u8; 32]);
    // SAFETY: live locals of the stated lengths.
    let status = unsafe {
        narwhal_master_store_put_v1(
            key.as_ptr(),
            key.len(),
            data.as_ptr(),
            data.len(),
            b"TopoDS_Shape".as_ptr(),
            12,
            &mut generation,
            sha.as_mut_ptr(),
        )
    };
    assert_eq!(status, OK, "put {key}");
    generation
}

fn bind(object: &[u8; 16], key: &str, generation: u64) {
    // SAFETY: live locals.
    let status = unsafe {
        narwhal_master_store_bind_object_v1(object.as_ptr(), key.as_ptr(), key.len(), generation)
    };
    assert_eq!(status, OK);
}

fn active_object_state(object: &[u8; 16]) -> (i64, u64, Vec<u8>, Vec<u8>) {
    let (mut generation, mut key) = (0u64, vec![0u8; 64]);
    // SAFETY: live locals.
    let n = unsafe {
        narwhal_master_store_object_v1(object.as_ptr(), &mut generation, key.as_mut_ptr(), 64)
    };
    if n < 0 {
        return (n, generation, Vec::new(), Vec::new());
    }
    key.truncate(n as usize);
    let mut data = vec![0u8; 64];
    // SAFETY: live locals.
    let data_n = unsafe {
        narwhal_master_store_read_v1(
            key.as_ptr(),
            key.len(),
            0,
            generation,
            data.as_mut_ptr(),
            data.len(),
        )
    };
    assert!(data_n >= 0);
    data.truncate(data_n as usize);
    (n, generation, key, data)
}

fn make_record(object: [u8; 16], key: &[u8], generation: u64) -> BindingSwitchCandidateRecordV1 {
    BindingSwitchCandidateRecordV1 {
        abi_version: 1,
        record_size: 48,
        object,
        generation,
        key: key.as_ptr(),
        key_len: key.len() as u64,
    }
}

fn prepare_records(records: &[BindingSwitchCandidateRecordV1]) -> (i32, u64) {
    let ptr = if records.is_empty() {
        null()
    } else {
        records.as_ptr()
    };
    let request = BindingSwitchPrepareRequestV1 {
        abi_version: 1,
        record_size: 32,
        count: records.len() as u64,
        records: ptr,
        records_byte_len: (records.len() * 48) as u64,
    };
    let mut token = SENTINEL;
    // SAFETY: live locals of stated sizes.
    let status = unsafe { narwhal_binding_switch_prepare_prepare_v1(&request, &mut token) };
    (status, token)
}

fn commit_ok(token: u64) -> BindingSwitchCommitReceiptV1 {
    let mut receipt = BindingSwitchCommitReceiptV1 {
        abi_version: 1,
        record_size: 32,
        token: 0,
        record_count: SENTINEL,
        pinned_bytes: SENTINEL,
    };
    // SAFETY: initialized receipt local.
    let status = unsafe { narwhal_binding_switch_prepare_commit_v1(token, &mut receipt) };
    assert_eq!(status, OK);
    receipt
}

fn stats_ok() -> BindingSwitchPrepareStatsV1 {
    let mut stats = BindingSwitchPrepareStatsV1 {
        abi_version: 1,
        record_size: 88,
        open_transactions: SENTINEL,
        prepared_transactions: SENTINEL,
        sealed_transactions: SENTINEL,
        open_inspection_leases: SENTINEL,
        live_pinned_records: SENTINEL,
        live_pinned_bytes: SENTINEL,
        max_transactions: 0,
        max_inspection_leases: 0,
        max_pinned_bytes: 0,
        closing: 99,
        reserved: 99,
    };
    // SAFETY: initialized stats local.
    let status = unsafe { narwhal_binding_switch_prepare_stats_v1(&mut stats) };
    assert_eq!(status, OK);
    stats
}

fn inspect_all(token: u64) -> Vec<u8> {
    // SAFETY: null/0 is the documented length query.
    let required = unsafe { narwhal_binding_switch_prepare_inspect_v1(token, null_mut(), 0) };
    assert!(required >= 48, "required={required}");
    let mut out = vec![0u8; required as usize];
    // SAFETY: output addresses required writable bytes.
    let got =
        unsafe { narwhal_binding_switch_prepare_inspect_v1(token, out.as_mut_ptr(), out.len()) };
    assert_eq!(got, required);
    out
}

fn lease_read_all(lease_token: u64) -> Vec<u8> {
    // SAFETY: null/0 length query.
    let required =
        unsafe { narwhal_binding_switch_prepare_inspect_lease_read_v1(lease_token, null_mut(), 0) };
    assert!(required >= 48, "required={required}");
    let mut out = vec![0u8; required as usize];
    // SAFETY: output addresses required writable bytes.
    let got = unsafe {
        narwhal_binding_switch_prepare_inspect_lease_read_v1(
            lease_token,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(got, required);
    out
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedRecord {
    uuid: [u8; 16],
    generation: u64,
    key: Vec<u8>,
    data: Vec<u8>,
    recipe: Option<Vec<u8>>,
    wrapper: Vec<u8>,
    sha256: [u8; 32],
}

/// Independent decoder using literal byte offsets from narwhal_binding_switch_prepare.h.
fn decode_candidate(bytes: &[u8]) -> (u64, u32, u64, u64, Vec<ParsedRecord>) {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    assert!(bytes.len() >= 48);
    assert_eq!(u32_at(0), 1, "header abi_version");
    assert_eq!(u32_at(4), 48, "header record_size");
    let token = u64_at(8);
    let state = u32_at(16);
    assert_eq!(u32_at(20), 0, "header flags");
    let record_count = u64_at(24);
    let pinned_bytes = u64_at(32);
    assert_eq!(u64_at(40), 0, "header reserved");

    let mut at = 48usize;
    let mut parsed = Vec::new();
    for _ in 0..record_count {
        assert_eq!(u32_at(at), 1, "record abi_version");
        let size = u32_at(at + 4) as usize;
        assert_eq!(u32_at(at + 8), 1, "record kind");
        let flags = u32_at(at + 12);
        let uuid: [u8; 16] = bytes[at + 16..at + 32].try_into().unwrap();
        let generation = u64_at(at + 32);
        let key_len = u64_at(at + 40) as usize;
        let data_len = u64_at(at + 48) as usize;
        let recipe_len = u64_at(at + 56) as usize;
        let wrapper_len = u64_at(at + 64) as usize;
        let sha256: [u8; 32] = bytes[at + 72..at + 104].try_into().unwrap();
        assert_eq!(size, 104 + key_len + data_len + recipe_len + wrapper_len);
        assert_eq!(flags & 1 == 1, recipe_len > 0);
        let mut p = at + 104;
        let mut take = |n: usize| {
            let s = bytes[p..p + n].to_vec();
            p += n;
            s
        };
        let key = take(key_len);
        let data = take(data_len);
        let recipe = if recipe_len > 0 {
            Some(take(recipe_len))
        } else {
            None
        };
        let wrapper = take(wrapper_len);
        assert_eq!(p, at + size);
        parsed.push(ParsedRecord {
            uuid,
            generation,
            key,
            data,
            recipe,
            wrapper,
            sha256,
        });
        at += size;
    }
    assert_eq!(at, bytes.len());
    (token, state, record_count, pinned_bytes, parsed)
}

fn setup_active_old_and_new() -> (u64, u64, u64) {
    assert_eq!(narwhal_master_store_clear_v1(), OK);
    assert_eq!(narwhal_history_abi(), 1);
    let history = history_ok(json!({"op":"create","limit":4}))["result"]["history"]
        .as_u64()
        .unwrap();
    let g_old = put("old", OLD_BYTES);
    let g_new = put("new", NEW_BYTES);
    bind(&A, "old", g_old);
    (history, g_old, g_new)
}

#[test]
fn literal_prepare_seal_inspect_release_preserves_active_store_and_no_undo() {
    let mut scope = TestScope::new();
    assert_eq!(narwhal_binding_switch_prepare_abi(), 1);
    let (history, g_old, g_new) = setup_active_old_and_new();

    // Active Store A resolves old -> [7] before prepare.
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );

    // Prepare candidate A -> new.
    let recs = [make_record(A, b"new", g_new)];
    let (status, tok) = prepare_records(&recs);
    assert_eq!(status, OK);
    scope.track_tx(tok);
    assert_ne!(tok, 0);
    assert_ne!(tok, SENTINEL);

    // Active Store A must still resolve old -> [7] after prepare.
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );
    let st_prep = stats_ok();
    assert_eq!(st_prep.open_transactions, 1);
    assert_eq!(st_prep.prepared_transactions, 1);
    assert_eq!(st_prep.sealed_transactions, 0);
    assert_eq!(st_prep.live_pinned_records, 1);
    assert_eq!(st_prep.live_pinned_bytes, 1);

    // Seal candidate via commit_v1.
    let receipt = commit_ok(tok);
    assert_eq!(receipt.token, tok);
    assert_eq!(receipt.record_count, 1);
    assert_eq!(receipt.pinned_bytes, 1);

    // Active Store A must still resolve old -> [7] after seal.
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );

    // Capacity semantics: short inspect buffer leaves every byte untouched.
    let full = inspect_all(tok);
    let mut short = vec![0xA5u8; full.len() - 1];
    // SAFETY: short addresses full.len() - 1 writable bytes.
    let required =
        unsafe { narwhal_binding_switch_prepare_inspect_v1(tok, short.as_mut_ptr(), short.len()) };
    assert_eq!(required as usize, full.len());
    assert!(short.iter().all(|&b| b == 0xA5));

    // Independent decoder checks sealed candidate A -> new -> [8].
    let (dec_tok, state, count, pinned_bytes, parsed) = decode_candidate(&full);
    assert_eq!(dec_tok, tok);
    assert_eq!(state, STATE_SEALED);
    assert_eq!(count, 1);
    assert_eq!(pinned_bytes, 1);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].uuid, A);
    assert_eq!(parsed[0].generation, g_new);
    assert_eq!(parsed[0].key, b"new");
    assert_eq!(parsed[0].data, NEW_BYTES);
    assert_eq!(parsed[0].wrapper, b"TopoDS_Shape");
    let expected_sha: [u8; 32] = Sha256::digest(NEW_BYTES).into();
    assert_eq!(parsed[0].sha256, expected_sha);

    // Dropping unbound live key "new" succeeds because Store.objects only holds A -> old,
    // and the sealed candidate keeps "new" pinned until release.
    // SAFETY: live local slice.
    assert_eq!(
        unsafe { narwhal_master_store_drop_v1(b"new".as_ptr(), 3, g_new) },
        OK
    );
    let after_drop = inspect_all(tok);
    let (_, _, _, _, parsed_after_drop) = decode_candidate(&after_drop);
    assert_eq!(parsed_after_drop[0].data, NEW_BYTES);

    // Active Store A still resolves old -> [7] after inspect.
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );

    // Release closes sealed ownership and drains pins.
    assert_eq!(narwhal_binding_switch_prepare_release_v1(tok), OK);
    let st_rel = stats_ok();
    assert_eq!(st_rel.open_transactions, 0);
    assert_eq!(st_rel.sealed_transactions, 0);
    assert_eq!(st_rel.live_pinned_records, 0);
    assert_eq!(st_rel.live_pinned_bytes, 0);

    // Active Store A still resolves old -> [7] after release.
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );

    // No Undo record and no Store snapshot were created.
    let hist_info = history_ok(json!({"op":"info","history":history}));
    assert_eq!(hist_info["info"]["undo_count"], 0);
    assert_eq!(hist_info["info"]["redo_count"], 0);
    assert_eq!(hist_info["info"]["record_count"], 0);
    assert_eq!(hist_info["info"]["payload_count"], 0);
    let (mut entries, mut snaps, mut bytes) = (0u64, 0u64, 0u64);
    // SAFETY: live locals.
    assert_eq!(
        unsafe { narwhal_master_store_stats_v1(&mut entries, &mut snaps, &mut bytes) },
        OK
    );
    assert_eq!(snaps, 0);

    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn multi_record_candidate_sorts_by_uuid_and_preserves_recipes() {
    let mut scope = TestScope::new();
    let (history, g_old, g_new) = setup_active_old_and_new();
    let recipe = br#"{"kind":"extrude","distance":5}"#;
    // SAFETY: live locals.
    assert_eq!(
        unsafe {
            narwhal_master_store_set_recipe_v1(
                b"new".as_ptr(),
                3,
                g_new,
                recipe.as_ptr(),
                recipe.len(),
            )
        },
        OK
    );

    // Supply B before A; inspect must return sorted A then B.
    let recs = [make_record(B, b"new", g_new), make_record(A, b"old", g_old)];
    let (status, tok) = prepare_records(&recs);
    assert_eq!(status, OK);
    scope.track_tx(tok);
    let receipt = commit_ok(tok);
    assert_eq!(receipt.record_count, 2);
    // old (1) + new (1 + recipe 31) = 33 bytes
    assert_eq!(receipt.pinned_bytes, 1 + 1 + recipe.len() as u64);

    let (_, state, count, pinned_bytes, parsed) = decode_candidate(&inspect_all(tok));
    assert_eq!(state, STATE_SEALED);
    assert_eq!(count, 2);
    assert_eq!(pinned_bytes, 1 + 1 + recipe.len() as u64);
    assert_eq!(parsed[0].uuid, A);
    assert_eq!(parsed[0].data, OLD_BYTES);
    assert_eq!(parsed[0].recipe, None);
    assert_eq!(parsed[1].uuid, B);
    assert_eq!(parsed[1].data, NEW_BYTES);
    assert_eq!(parsed[1].recipe.as_deref(), Some(&recipe[..]));

    assert_eq!(narwhal_binding_switch_prepare_release_v1(tok), OK);
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );
    assert_eq!(active_object_state(&B).0, -(ABSENT as i64));

    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn abort_drops_candidate_pins_leaves_active_and_refuses_sealed() {
    let mut scope = TestScope::new();
    let (history, g_old, g_new) = setup_active_old_and_new();

    let recs = [make_record(A, b"new", g_new)];
    let (status, tok) = prepare_records(&recs);
    assert_eq!(status, OK);
    scope.track_tx(tok);

    // Prepared candidate can be inspected with state == STATE_PREPARED.
    let (_, state, count, _, parsed) = decode_candidate(&inspect_all(tok));
    assert_eq!(state, STATE_PREPARED);
    assert_eq!(count, 1);
    assert_eq!(parsed[0].data, NEW_BYTES);

    // Abort discards preparation and drains pins.
    assert_eq!(narwhal_binding_switch_prepare_abort_v1(tok), OK);
    let st = stats_ok();
    assert_eq!(st.open_transactions, 0);
    assert_eq!(st.live_pinned_records, 0);
    assert_eq!(st.live_pinned_bytes, 0);

    // Stale token refuses subsequent operations.
    assert_eq!(narwhal_binding_switch_prepare_abort_v1(tok), ABSENT);
    assert_eq!(narwhal_binding_switch_prepare_release_v1(tok), ABSENT);
    // SAFETY: null/0 length query on stale token.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_inspect_v1(tok, null_mut(), 0) },
        -(ABSENT as i64)
    );
    let mut receipt = BindingSwitchCommitReceiptV1 {
        abi_version: 1,
        record_size: 32,
        token: SENTINEL,
        record_count: SENTINEL,
        pinned_bytes: SENTINEL,
    };
    // SAFETY: live receipt.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_commit_v1(tok, &mut receipt) },
        ABSENT
    );
    assert_eq!(receipt.token, SENTINEL);

    // Active Store A still resolves old -> [7].
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );

    // Sealed candidate refuses abort_v1 and double commit_v1, and closes via release_v1.
    let (status2, tok2) = prepare_records(&recs);
    assert_eq!(status2, OK);
    scope.track_tx(tok2);
    let _ = commit_ok(tok2);
    assert_eq!(
        narwhal_binding_switch_prepare_abort_v1(tok2),
        ALREADY_SEALED
    );
    // SAFETY: live receipt.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_commit_v1(tok2, &mut receipt) },
        ALREADY_SEALED
    );
    assert_eq!(narwhal_binding_switch_prepare_release_v1(tok2), OK);
    assert_eq!(stats_ok().open_transactions, 0);

    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn empty_candidate_seals_to_empty_private_result_and_leaves_active_untouched() {
    let mut scope = TestScope::new();
    let (history, g_old, _g_new) = setup_active_old_and_new();

    // Active Store has A -> old [7]. Empty candidate must NOT copy Store.objects.
    let (status, tok) = prepare_records(&[]);
    assert_eq!(status, OK);
    scope.track_tx(tok);

    let receipt = commit_ok(tok);
    assert_eq!(receipt.token, tok);
    assert_eq!(receipt.record_count, 0);
    assert_eq!(receipt.pinned_bytes, 0);

    let bytes = inspect_all(tok);
    let (dec_tok, state, count, pinned_bytes, parsed) = decode_candidate(&bytes);
    assert_eq!(dec_tok, tok);
    assert_eq!(state, STATE_SEALED);
    assert_eq!(count, 0);
    assert_eq!(pinned_bytes, 0);
    assert!(parsed.is_empty());

    assert_eq!(narwhal_binding_switch_prepare_release_v1(tok), OK);
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );

    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn invalid_candidates_and_malformed_abi_refuse_without_side_effects() {
    let _scope = TestScope::new();
    let (history, g_old, g_new) = setup_active_old_and_new();
    let before_stats = stats_ok();

    // Semantic validation refusals: wrong generation, missing key, nil UUID, duplicate UUID, zero gen, bad ASCII key.
    let bad_cases = [
        (vec![make_record(A, b"new", g_new + 1)], GENERATION_MISMATCH),
        (vec![make_record(A, b"missing", g_new)], ABSENT),
        (vec![make_record([0; 16], b"new", g_new)], INVALID),
        (
            vec![make_record(A, b"new", g_new), make_record(A, b"old", g_old)],
            INVALID,
        ),
        (vec![make_record(A, b"new", 0)], INVALID),
        (vec![make_record(A, b"", g_new)], INVALID),
        (vec![make_record(A, b"bad key", g_new)], INVALID),
    ];
    for (recs, expected_status) in bad_cases {
        let (status, tok) = prepare_records(&recs);
        assert_eq!(status, expected_status);
        assert_eq!(tok, SENTINEL, "refused prepare must not write token");
        assert_eq!(stats_ok(), before_stats);
        assert_eq!(
            active_object_state(&A),
            (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
        );
    }

    // Malformed ABI / version / record_size / count mismatch / overflow / aliasing / null pointers.
    let mut tok = SENTINEL;
    let valid_rec = make_record(A, b"new", g_new);
    let valid_req = BindingSwitchPrepareRequestV1 {
        abi_version: 1,
        record_size: 32,
        count: 1,
        records: &valid_rec,
        records_byte_len: 48,
    };
    // SAFETY: documented negative pointer tests.
    unsafe {
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(null(), &mut tok),
            INVALID
        );
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&valid_req, null_mut()),
            INVALID
        );

        let bad_abi = BindingSwitchPrepareRequestV1 {
            abi_version: 2,
            ..valid_req
        };
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&bad_abi, &mut tok),
            INVALID
        );

        let bad_size = BindingSwitchPrepareRequestV1 {
            record_size: 16,
            ..valid_req
        };
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&bad_size, &mut tok),
            INVALID
        );

        let bad_byte_len = BindingSwitchPrepareRequestV1 {
            records_byte_len: 40,
            ..valid_req
        };
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&bad_byte_len, &mut tok),
            INVALID
        );

        let overflow_count = BindingSwitchPrepareRequestV1 {
            count: u64::MAX / 48 + 1,
            records: null(),
            records_byte_len: 0,
            ..valid_req
        };
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&overflow_count, &mut tok),
            LIMIT
        );

        let bad_rec_abi = BindingSwitchCandidateRecordV1 {
            abi_version: 9,
            ..valid_rec
        };
        let req_bad_rec = BindingSwitchPrepareRequestV1 {
            records: &bad_rec_abi,
            ..valid_req
        };
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&req_bad_rec, &mut tok),
            INVALID
        );

        let bad_rec_size = BindingSwitchCandidateRecordV1 {
            record_size: 40,
            ..valid_rec
        };
        let req_bad_rec_size = BindingSwitchPrepareRequestV1 {
            records: &bad_rec_size,
            ..valid_req
        };
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&req_bad_rec_size, &mut tok),
            INVALID
        );

        // Aliasing: token overlaps request.
        let mut req_buf = valid_req;
        let alias_req_tok = (&raw mut req_buf).cast::<u64>();
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&req_buf, alias_req_tok),
            INVALID
        );

        // Aliasing: token overlaps records.
        let mut rec_buf = valid_rec;
        let req_alias_rec = BindingSwitchPrepareRequestV1 {
            records: &rec_buf,
            ..valid_req
        };
        let alias_rec_tok = (&raw mut rec_buf).cast::<u64>();
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&req_alias_rec, alias_rec_tok),
            INVALID
        );

        // Aliasing: token overlaps key bytes (must be 8-byte aligned).
        #[repr(C, align(8))]
        struct AlignedKey([u8; 8]);
        let mut aligned_key = AlignedKey([b'n', b'e', b'w', 0, 0, 0, 0, 0u8]);
        let rec_alias_key = BindingSwitchCandidateRecordV1 {
            key: aligned_key.0.as_ptr(),
            key_len: 3,
            ..valid_rec
        };
        let req_alias_key = BindingSwitchPrepareRequestV1 {
            records: &rec_alias_key,
            ..valid_req
        };
        let alias_key_tok = (&raw mut aligned_key.0).cast::<u64>();
        assert_eq!(
            narwhal_binding_switch_prepare_prepare_v1(&req_alias_key, alias_key_tok),
            INVALID
        );

        // Inspect null output with nonzero capacity refused.
        assert_eq!(
            narwhal_binding_switch_prepare_inspect_v1(1, null_mut(), 16),
            -(INVALID as i64)
        );
        assert_eq!(
            narwhal_binding_switch_prepare_inspect_lease_read_v1(1, null_mut(), 16),
            -(INVALID as i64)
        );

        // Commit / stats bad headers refuse without overwriting fields.
        let mut bad_receipt = BindingSwitchCommitReceiptV1 {
            abi_version: 2,
            record_size: 32,
            token: SENTINEL,
            record_count: SENTINEL,
            pinned_bytes: SENTINEL,
        };
        assert_eq!(
            narwhal_binding_switch_prepare_commit_v1(1, &mut bad_receipt),
            INVALID
        );
        assert_eq!(bad_receipt.token, SENTINEL);

        let mut bad_stats = BindingSwitchPrepareStatsV1 {
            abi_version: 1,
            record_size: 40,
            open_transactions: SENTINEL,
            prepared_transactions: SENTINEL,
            sealed_transactions: SENTINEL,
            open_inspection_leases: SENTINEL,
            live_pinned_records: SENTINEL,
            live_pinned_bytes: SENTINEL,
            max_transactions: 0,
            max_inspection_leases: 0,
            max_pinned_bytes: 0,
            closing: 99,
            reserved: 99,
        };
        assert_eq!(
            narwhal_binding_switch_prepare_stats_v1(&mut bad_stats),
            INVALID
        );
        assert_eq!(bad_stats.open_transactions, SENTINEL);
    }
    assert_eq!(tok, SENTINEL);
    assert_eq!(stats_ok(), before_stats);

    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn close_rejects_new_cancels_pending_drains_outstanding_lease_and_rejects_reused_slot() {
    let mut scope = TestScope::new();
    let (history, g_old, g_new) = setup_active_old_and_new();

    // Prepare t1 (and seal it) and t2 (keep Prepared).
    let recs_new = [make_record(A, b"new", g_new)];
    let recs_old = [make_record(B, b"old", g_old)];
    let (s1, t1) = prepare_records(&recs_new);
    assert_eq!(s1, OK);
    scope.track_tx(t1);
    let _ = commit_ok(t1);

    let (s2, t2) = prepare_records(&recs_old);
    assert_eq!(s2, OK);
    scope.track_tx(t2);

    // Acquire an outstanding inspection lease on sealed t1.
    let mut lease1 = SENTINEL;
    // SAFETY: live local u64.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_inspect_lease_acquire_v1(t1, &mut lease1) },
        OK
    );
    scope.track_lease(lease1);
    assert_ne!(lease1, 0);
    assert_ne!(lease1, SENTINEL);

    // close_v1 cancels pending t2, marks closing, and returns BUSY while t1 and lease1 stay open.
    assert_eq!(narwhal_binding_switch_prepare_close_v1(), BUSY);
    let st_busy = stats_ok();
    assert_eq!(st_busy.closing, 1);
    assert_eq!(st_busy.prepared_transactions, 0);
    assert_eq!(st_busy.sealed_transactions, 1);
    assert_eq!(st_busy.open_inspection_leases, 1);

    // Pending t2 was cancelled and refuses inspect/commit.
    // SAFETY: null/0 length query.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_inspect_v1(t2, null_mut(), 0) },
        -(ABSENT as i64)
    );
    let mut receipt = BindingSwitchCommitReceiptV1 {
        abi_version: 1,
        record_size: 32,
        token: SENTINEL,
        record_count: SENTINEL,
        pinned_bytes: SENTINEL,
    };
    // SAFETY: live receipt.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_commit_v1(t2, &mut receipt) },
        ABSENT
    );

    // Closing rejects new prepare_v1 and inspect_lease_acquire_v1 with CLOSED, without writing outputs.
    let (s_closed, t_closed) = prepare_records(&recs_new);
    assert_eq!(s_closed, CLOSED);
    assert_eq!(t_closed, SENTINEL);
    let mut lease_closed = SENTINEL;
    // SAFETY: live u64.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_inspect_lease_acquire_v1(t1, &mut lease_closed) },
        CLOSED
    );
    assert_eq!(lease_closed, SENTINEL);
    assert_eq!(narwhal_binding_switch_prepare_reopen_v1(), BUSY);

    // Release t1 while lease1 is still outstanding:
    // t1 is now closed/released and refuses inspect/commit, while lease1 drains safely!
    assert_eq!(narwhal_binding_switch_prepare_release_v1(t1), OK);
    // SAFETY: null/0 length query.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_inspect_v1(t1, null_mut(), 0) },
        -(ABSENT as i64)
    );
    // SAFETY: live receipt.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_commit_v1(t1, &mut receipt) },
        ABSENT
    );
    // Facility is still BUSY because lease1 is open and retains its pins.
    assert_eq!(narwhal_binding_switch_prepare_close_v1(), BUSY);
    assert_eq!(stats_ok().live_pinned_records, 1);

    // Outstanding lease1 still reads valid bytes safely.
    let leased_bytes = lease_read_all(lease1);
    let (dec_tok, dec_state, dec_count, _, dec_recs) = decode_candidate(&leased_bytes);
    assert_eq!(dec_tok, t1);
    assert_eq!(dec_state, STATE_SEALED);
    assert_eq!(dec_count, 1);
    assert_eq!(dec_recs[0].data, NEW_BYTES);

    // Release lease1 -> pins drain to 0, close_v1 and reopen_v1 succeed.
    assert_eq!(
        narwhal_binding_switch_prepare_inspect_lease_release_v1(lease1),
        OK
    );
    assert_eq!(
        narwhal_binding_switch_prepare_inspect_lease_release_v1(lease1),
        ABSENT
    );
    // SAFETY: null/0 length query on released lease.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_inspect_lease_read_v1(lease1, null_mut(), 0) },
        -(ABSENT as i64)
    );
    let st_drained = stats_ok();
    assert_eq!(st_drained.open_transactions, 0);
    assert_eq!(st_drained.open_inspection_leases, 0);
    assert_eq!(st_drained.live_pinned_records, 0);
    assert_eq!(st_drained.live_pinned_bytes, 0);

    assert_eq!(narwhal_binding_switch_prepare_close_v1(), OK);
    assert_eq!(narwhal_binding_switch_prepare_reopen_v1(), OK);

    // Prepare t3 after reopen (reuses slot 0!): closed/released t1 and t2 MUST still refuse inspect/commit!
    let (s3, t3) = prepare_records(&recs_new);
    assert_eq!(s3, OK);
    scope.track_tx(t3);
    assert_ne!(t3, t1);
    assert_ne!(t3, t2);
    // SAFETY: null/0 length query.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_inspect_v1(t1, null_mut(), 0) },
        -(ABSENT as i64)
    );
    // SAFETY: live receipt.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_commit_v1(t1, &mut receipt) },
        ABSENT
    );
    // SAFETY: null/0 length query.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_inspect_v1(t2, null_mut(), 0) },
        -(ABSENT as i64)
    );
    // SAFETY: live receipt.
    assert_eq!(
        unsafe { narwhal_binding_switch_prepare_commit_v1(t2, &mut receipt) },
        ABSENT
    );

    assert_eq!(narwhal_binding_switch_prepare_release_v1(t3), OK);
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );

    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn safe_rust_wrapper_covers_prepare_seal_inspect_lease_abort_and_release() {
    let mut scope = TestScope::new();
    let (history, g_old, g_new) = setup_active_old_and_new();

    let tok = scope.track_tx(
        prepare(&[CandidateRecordInput {
            object: A,
            key: b"new",
            generation: g_new,
        }])
        .unwrap(),
    );
    let prep_view = inspect_decoded(tok).unwrap();
    assert_eq!(prep_view.state, CandidateState::Prepared);
    assert_eq!(prep_view.records.len(), 1);
    assert_eq!(prep_view.records[0].data, NEW_BYTES);

    let lease = scope.track_lease(acquire_inspection_lease(tok).unwrap());
    let receipt = commit(tok).unwrap();
    assert_eq!(receipt.record_count, 1);

    // Lease acquired before commit keeps its snapshot state (Prepared), while
    // inspect_decoded(tok) reflects Sealed.
    let (_, lease_state, _, _, lease_recs) =
        decode_candidate(&read_inspection_lease_bytes(lease).unwrap());
    assert_eq!(lease_state, STATE_PREPARED);
    assert_eq!(lease_recs[0].data, NEW_BYTES);
    assert_eq!(inspect_decoded(tok).unwrap().state, CandidateState::Sealed);

    release_inspection_lease(lease).unwrap();
    assert_eq!(abort(tok), Err(ALREADY_SEALED));
    release(tok).unwrap();

    // Prepared abort via safe Rust wrapper.
    let tok_abort = scope.track_tx(
        prepare(&[CandidateRecordInput {
            object: B,
            key: b"old",
            generation: g_old,
        }])
        .unwrap(),
    );
    abort(tok_abort).unwrap();
    assert_eq!(stats().unwrap().live_pinned_records, 0);
    assert_eq!(
        active_object_state(&A),
        (3, g_old, b"old".to_vec(), OLD_BYTES.to_vec())
    );

    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}
