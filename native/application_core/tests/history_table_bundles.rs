// SPDX-License-Identifier: GPL-3.0-or-later

//! #690 A1 future history: exact table-bundle ownership on existing history payloads.
//!
//! Expected outputs are derived from fixture literals, real openNURBS `.3dm` table
//! chunks extracted independently from `spike/fixtures/compat/saved-0f51295b.3dm.zlib`,
//! and an independent header-offset decoder — never the producer's own serializer.

use flate2::read::ZlibDecoder;
use narwhal_application_core::history_table_bundles::*;
use narwhal_application_core::master_store::{
    ABSENT, EXISTS, INVALID, LIMIT, OK, narwhal_master_store_clear_v1, narwhal_master_store_put_v1,
    narwhal_master_store_stats_v1,
};
use narwhal_application_core::{narwhal_history_abi, narwhal_history_json};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Barrier, Mutex};

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

const SENTINEL: u64 = 0xDEAD_BEEF_CAFE_BABEu64;

const UUID_0: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const UUID_1: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const UUID_2: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3];
const UUID_MAT_0: [u8; 16] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];

fn history_call(v: Value) -> Value {
    let input = serde_json::to_vec(&v).unwrap();
    let mut out = vec![0u8; 8192];
    let n =
        unsafe { narwhal_history_json(input.as_ptr(), input.len(), out.as_mut_ptr(), out.len()) };
    assert!(n > 0, "{v}");
    serde_json::from_slice(&out[..n as usize]).unwrap()
}

fn history_ok(v: Value) -> Value {
    let r = history_call(v);
    assert_eq!(r["status"], "ok", "{r}");
    r
}

fn create_history(limit: u64) -> u64 {
    assert_eq!(narwhal_history_abi(), 1);
    history_ok(json!({"op":"create","limit":limit}))["result"]["history"]
        .as_u64()
        .unwrap()
}

fn register_payload(history: u64) -> u64 {
    history_ok(json!({"op":"register_payload","history":history}))["result"]["payload"]
        .as_u64()
        .unwrap()
}

fn commit_step(history: u64, name: &str, before: u64) -> u64 {
    let serial =
        history_ok(json!({"op":"begin","history":history,"name":name}))["info"]["open_record"]
            .as_u64()
            .unwrap();
    assert_eq!(
        history_ok(json!({"op":"capture","history":history,"payload":before}))["result"]["captured"],
        true
    );
    assert_eq!(
        history_ok(json!({"op":"end","history":history}))["result"]["committed"],
        true
    );
    serial
}

/// Independent `.3dm` chunk extractor from the repository's public v80 compatibility fixture.
fn load_3dm_table_chunks() -> BTreeMap<u32, Vec<u8>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("spike/fixtures/compat/saved-0f51295b.3dm.zlib");
    let compressed = std::fs::read(&path).expect("compat 3dm fixture exists");
    let mut decoder = ZlibDecoder::new(&compressed[..]);
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw).expect("decompress 3dm");
    assert!(raw.starts_with(b"3D Geometry File Format       80"));

    let mut chunks = BTreeMap::new();
    let mut pos = 32usize;
    while pos + 12 <= raw.len() {
        let tcode = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap());
        let size = u64::from_le_bytes(raw[pos + 4..pos + 12].try_into().unwrap()) as usize;
        if tcode == 0x7FFF || size == 0 {
            break;
        }
        let end = pos + 12 + size;
        assert!(end <= raw.len());
        chunks.insert(tcode, raw[pos..end].to_vec());
        pos = end;
    }
    chunks
}

struct ParsedEntry {
    table_kind: u32,
    archive_family: u32,
    index: u32,
    flags: u32,
    uuid: [u8; 16],
    bytes: Vec<u8>,
    ref_metadata: Vec<u8>,
}

/// Independent binary decoder using literal byte offsets from `narwhal_history_table_bundles.h`.
fn decode_bundle(raw: &[u8]) -> (u64, u64, u64, Vec<ParsedEntry>) {
    let u32_at = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(raw[at..at + 8].try_into().unwrap());

    assert_eq!(u32_at(0), 1, "header abi_version");
    assert_eq!(u32_at(4), 40, "header record_size");
    let token = u64_at(8);
    let history = u64_at(16);
    let payload = u64_at(24);
    let entry_count = u64_at(32);

    let mut at = 40usize;
    let mut entries = Vec::new();
    for _ in 0..entry_count {
        assert_eq!(u32_at(at), 1, "entry abi_version");
        let rec_size = u32_at(at + 4) as usize;
        let table_kind = u32_at(at + 8);
        let archive_family = u32_at(at + 12);
        let index = u32_at(at + 16);
        let flags = u32_at(at + 20);
        let uuid: [u8; 16] = raw[at + 24..at + 40].try_into().unwrap();
        let bytes_len = u64_at(at + 40) as usize;
        let meta_len = u64_at(at + 48) as usize;
        assert_eq!(rec_size, 56 + bytes_len + meta_len);
        let p = at + 56;
        let bytes = raw[p..p + bytes_len].to_vec();
        let ref_metadata = raw[p + bytes_len..p + bytes_len + meta_len].to_vec();
        entries.push(ParsedEntry {
            table_kind,
            archive_family,
            index,
            flags,
            uuid,
            bytes,
            ref_metadata,
        });
        at += rec_size;
    }
    assert_eq!(at, raw.len(), "records must consume the exact buffer");
    (token, history, payload, entries)
}

fn make_entry<'a>(
    table_kind: u32,
    archive_family: u32,
    index: u32,
    flags: u32,
    uuid: [u8; 16],
    bytes: &'a [u8],
    ref_metadata: &'a [u8],
) -> TableBundleEntryV1 {
    TableBundleEntryV1 {
        abi_version: 1,
        record_size: 72,
        table_kind,
        archive_family,
        index,
        flags,
        uuid,
        bytes: if bytes.is_empty() {
            null()
        } else {
            bytes.as_ptr()
        },
        bytes_len: bytes.len() as u64,
        ref_metadata: if ref_metadata.is_empty() {
            null()
        } else {
            ref_metadata.as_ptr()
        },
        ref_metadata_len: ref_metadata.len() as u64,
    }
}

fn attach_entries(history: u64, payload: u64, entries: &[TableBundleEntryV1]) -> i32 {
    let req = TableBundleAttachV1 {
        abi_version: 1,
        record_size: 48,
        history,
        payload,
        entries: if entries.is_empty() {
            null()
        } else {
            entries.as_ptr()
        },
        entry_count: entries.len() as u64,
        entries_byte_len: (entries.len() * 72) as u64,
    };
    unsafe { narwhal_history_table_bundles_attach_v1(&req) }
}

fn acquire_ok(history: u64, payload: u64) -> u64 {
    let mut token = SENTINEL;
    let status = unsafe { narwhal_history_table_bundles_acquire_v1(history, payload, &mut token) };
    assert_eq!(status, OK, "acquire_v1({history}, {payload})");
    assert_ne!(token, SENTINEL);
    assert_ne!(token, 0);
    token
}

fn read_all(token: u64) -> Vec<u8> {
    let required = unsafe { narwhal_history_table_bundles_read_v1(token, null_mut(), 0) };
    assert!(required >= 40, "query required={required}");
    let mut out = vec![0u8; required as usize];
    let got = unsafe { narwhal_history_table_bundles_read_v1(token, out.as_mut_ptr(), out.len()) };
    assert_eq!(got, required);
    out
}

#[test]
fn sparse_slots_0_and_2_deleted_1_and_3dm_chunks_round_trip_exact_bytes() {
    let _serial = serial();
    assert_eq!(narwhal_history_table_bundles_abi(), 1);
    assert_eq!(std::mem::size_of::<TableBundleAttachV1>(), 48);
    assert_eq!(std::mem::size_of::<TableBundleEntryV1>(), 72);

    let chunks = load_3dm_table_chunks();
    let layer_chunk = &chunks[&0x1000_0011];
    let settings_chunk = &chunks[&0x1000_0015];
    let material_chunk = &chunks[&0x1000_0010];

    let h = create_history(8);
    let p = register_payload(h);
    let _r = commit_step(h, "layer-material-edit", p);

    let meta0 = br#"{"parent":"00000000-0000-0000-0000-000000000000","mat":0}"#;
    let meta2 = br#"{"parent":"01000000-0000-0000-0000-000000000001","mat":0}"#;
    let entries = [
        make_entry(TABLE_KIND_LAYER, 80, 0, 0, UUID_0, layer_chunk, meta0),
        make_entry(
            TABLE_KIND_LAYER,
            80,
            1,
            FLAG_DELETED,
            UUID_1,
            &[],
            br#"{"deleted":true}"#,
        ),
        make_entry(TABLE_KIND_LAYER, 80, 2, 0, UUID_2, settings_chunk, meta2),
        make_entry(
            TABLE_KIND_MATERIAL,
            80,
            0,
            0,
            UUID_MAT_0,
            material_chunk,
            b"",
        ),
    ];
    assert_eq!(attach_entries(h, p, &entries), OK);

    let token = acquire_ok(h, p);
    // Capacity query & short-buffer no-write check.
    let required = unsafe { narwhal_history_table_bundles_read_v1(token, null_mut(), 0) };
    let mut short = vec![0xA5u8; (required - 1) as usize];
    let got_short =
        unsafe { narwhal_history_table_bundles_read_v1(token, short.as_mut_ptr(), short.len()) };
    assert_eq!(got_short, required);
    assert!(
        short.iter().all(|b| *b == 0xA5),
        "short read must leave output untouched"
    );
    assert_eq!(
        unsafe { narwhal_history_table_bundles_read_v1(token, null_mut(), 8) },
        -(INVALID as i64)
    );

    let raw = read_all(token);
    let (tok, hist, pay, parsed) = decode_bundle(&raw);
    assert_eq!((tok, hist, pay), (token, h, p));
    assert_eq!(parsed.len(), 4);

    assert_eq!(parsed[0].table_kind, TABLE_KIND_LAYER);
    assert_eq!(parsed[0].archive_family, 80);
    assert_eq!(parsed[0].index, 0);
    assert_eq!(parsed[0].flags, 0);
    assert_eq!(parsed[0].uuid, UUID_0);
    assert_eq!(parsed[0].bytes, *layer_chunk);
    assert_eq!(parsed[0].ref_metadata, meta0);

    assert_eq!(parsed[1].table_kind, TABLE_KIND_LAYER);
    assert_eq!(parsed[1].index, 1);
    assert_eq!(parsed[1].flags, FLAG_DELETED);
    assert_eq!(parsed[1].uuid, UUID_1);
    assert!(parsed[1].bytes.is_empty());

    assert_eq!(parsed[2].table_kind, TABLE_KIND_LAYER);
    assert_eq!(parsed[2].index, 2);
    assert_eq!(parsed[2].flags, 0);
    assert_eq!(parsed[2].uuid, UUID_2);
    assert_eq!(parsed[2].bytes, *settings_chunk);
    assert_eq!(parsed[2].ref_metadata, meta2);

    assert_eq!(parsed[3].table_kind, TABLE_KIND_MATERIAL);
    assert_eq!(parsed[3].index, 0);
    assert_eq!(parsed[3].uuid, UUID_MAT_0);
    assert_eq!(parsed[3].bytes, *material_chunk);
    assert!(parsed[3].ref_metadata.is_empty());

    assert_eq!(narwhal_history_table_bundles_release_v1(token), OK);
    assert_eq!(narwhal_history_table_bundles_release_v1(token), ABSENT);
    assert_eq!(
        unsafe { narwhal_history_table_bundles_read_v1(token, null_mut(), 0) },
        -(ABSENT as i64)
    );

    history_ok(json!({"op":"close","history":h}));
}

#[test]
fn clear_retains_bundle_under_escaped_record_lease_and_release_frees_once() {
    let _serial = serial();
    let (live0, freed0, double0) = bundle_stats();
    let chunks = load_3dm_table_chunks();
    let layer_chunk = &chunks[&0x1000_0011];
    let group_chunk = &chunks[&0x1000_0018];

    let h = create_history(4);
    let p = register_payload(h);
    let rec = commit_step(h, "retained-step", p);
    history_ok(json!({"op":"retain_record","history":h,"record":rec}));

    // Sparse slots 0 and 2 (slot 1 deleted/absent).
    let entries = [
        make_entry(TABLE_KIND_GROUP, 80, 0, 0, UUID_0, layer_chunk, b"slot0"),
        make_entry(TABLE_KIND_GROUP, 80, 2, 0, UUID_2, group_chunk, b"slot2"),
    ];
    assert_eq!(attach_entries(h, p, &entries), OK);
    assert_eq!(bundle_stats(), (live0 + 1, freed0, double0));

    // Clear the stack while the escaped record lease is still held:
    // T MUST remain attached and readable!
    history_ok(json!({"op":"clear","history":h}));
    assert_eq!(
        bundle_stats(),
        (live0 + 1, freed0, double0),
        "clear must retain T while escaped record lease holds P"
    );

    let token = acquire_ok(h, p);
    let raw = read_all(token);
    let (_, _, _, parsed) = decode_bundle(&raw);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].index, 0);
    assert_eq!(parsed[0].uuid, UUID_0);
    assert_eq!(parsed[0].bytes, *layer_chunk);
    assert_eq!(parsed[1].index, 2);
    assert_eq!(parsed[1].uuid, UUID_2);
    assert_eq!(parsed[1].bytes, *group_chunk);
    assert_eq!(narwhal_history_table_bundles_release_v1(token), OK);
    // Releasing the read-lease does not free T while the escaped record holds P.
    assert_eq!(bundle_stats(), (live0 + 1, freed0, double0));

    // Releasing the escaped record reaps the record, drops P's refcount to 0, and frees T once.
    history_ok(json!({"op":"release_record","history":h,"record":rec}));
    assert_eq!(bundle_stats(), (live0, freed0 + 1, double0));

    let mut dead_tok = SENTINEL;
    let status = unsafe { narwhal_history_table_bundles_acquire_v1(h, p, &mut dead_tok) };
    assert_eq!(status, NO_BUNDLES);
    assert_eq!(dead_tok, SENTINEL);

    // CodeRabbit invariant: once reap frees P's table bundle, P cannot re-enter history
    // without its bundle (neither via capture nor re-attach), while DropPayload still cleans up.
    history_ok(json!({"op":"begin","history":h,"name":"reuse-after-reap"}));
    let reuse_cap = history_call(json!({"op":"capture","history":h,"payload":p}));
    assert_eq!(reuse_cap["status"], "error");
    assert_eq!(reuse_cap["code"], "invalid_payload");
    history_ok(json!({"op":"abandon","history":h}));
    assert_eq!(attach_entries(h, p, &entries), STALE);
    history_ok(json!({"op":"drop_payload","history":h,"payload":p}));

    // SetBefore replacing P detaches its bundle immediately when last reference drops,
    // while an existing read-lease survives until released.
    let p_swap = register_payload(h);
    let r_swap = commit_step(h, "swap-before", p_swap);
    assert_eq!(attach_entries(h, p_swap, &entries), OK);
    let swap_tok = acquire_ok(h, p_swap);
    history_ok(json!({"op":"set_before","history":h,"record":r_swap,"payload":null}));
    let mut rejected = SENTINEL;
    assert_eq!(
        unsafe { narwhal_history_table_bundles_acquire_v1(h, p_swap, &mut rejected) },
        NO_BUNDLES
    );
    assert_eq!(rejected, SENTINEL);
    assert_eq!(decode_bundle(&read_all(swap_tok)).3.len(), 2);
    assert_eq!(narwhal_history_table_bundles_release_v1(swap_tok), OK);
    history_ok(json!({"op":"ack_garbage","history":h,"payloads":[p_swap]}));

    history_ok(json!({"op":"close","history":h}));
}

#[test]
fn shared_before_after_and_multi_record_refs_never_double_free() {
    let _serial = serial();
    let (live0, freed0, double0) = bundle_stats();
    let h = create_history(8);
    let p = register_payload(h);

    let entries = [make_entry(
        TABLE_KIND_LINETYPE,
        80,
        0,
        0,
        UUID_0,
        b"linetype-exact",
        b"ref",
    )];
    assert_eq!(attach_entries(h, p, &entries), OK);
    assert_eq!(bundle_stats(), (live0 + 1, freed0, double0));

    // R1 holds P in BOTH before and after.
    let r1 = commit_step(h, "shared-before-after", p);
    history_ok(json!({"op":"set_after","history":h,"record":r1,"payload":p}));

    // R2 also holds P in before.
    let _r2 = commit_step(h, "second-ref", p);

    // Undo R2, then branch with R3 (different payload) so R2 is pruned from redo:
    // R1 still holds P in both before and after, so T must remain retained.
    let nav = history_ok(json!({"op":"prepare_nav","history":h,"direction":"undo","current":p}));
    let ticket = nav["result"]["ticket"].as_u64().unwrap();
    history_ok(json!({"op":"commit_nav","history":h,"ticket":ticket}));
    let p_branch = register_payload(h);
    let _r3 = commit_step(h, "branch-prunes-r2", p_branch);
    assert_eq!(bundle_stats(), (live0 + 1, freed0, double0));
    let tok = acquire_ok(h, p);
    assert_eq!(narwhal_history_table_bundles_release_v1(tok), OK);

    // Clear removes R1 (which holds P in both before and after) and R3: T freed once.
    history_ok(json!({"op":"clear","history":h}));
    assert_eq!(bundle_stats(), (live0, freed0 + 1, double0));

    // Also test single record with shared before/after cleared alone.
    let p2 = register_payload(h);
    assert_eq!(attach_entries(h, p2, &entries), OK);
    let r_shared = commit_step(h, "single-shared", p2);
    history_ok(json!({"op":"set_after","history":h,"record":r_shared,"payload":p2}));
    assert_eq!(bundle_stats(), (live0 + 1, freed0 + 1, double0));
    history_ok(json!({"op":"clear","history":h}));
    assert_eq!(bundle_stats(), (live0, freed0 + 2, double0));

    history_ok(json!({"op":"close","history":h}));
}

#[test]
fn close_rejects_new_leases_and_existing_read_survives_until_drained() {
    let _serial = serial();
    let (live0, freed0, double0) = bundle_stats();
    let h = create_history(4);
    let p = register_payload(h);
    let _r = commit_step(h, "step", p);

    let payload_bytes = b"exact-close-drain-bytes";
    let entries = [make_entry(
        TABLE_KIND_DIMSTYLE,
        80,
        0,
        0,
        UUID_0,
        payload_bytes,
        b"dim-ref",
    )];
    assert_eq!(attach_entries(h, p, &entries), OK);
    let tok = acquire_ok(h, p);
    assert_eq!(bundle_stats(), (live0 + 1, freed0, double0));

    // Close the history while `tok` is still open.
    history_ok(json!({"op":"close","history":h}));
    // Bundle must NOT be freed while `tok` is still alive.
    assert_eq!(bundle_stats(), (live0 + 1, freed0, double0));

    // New acquire on closed history is rejected; `*token` stays untouched.
    let mut rejected = SENTINEL;
    assert_eq!(
        unsafe { narwhal_history_table_bundles_acquire_v1(h, p, &mut rejected) },
        HISTORY_UNKNOWN
    );
    assert_eq!(rejected, SENTINEL);

    // New attach on closed history is rejected.
    assert_eq!(attach_entries(h, p, &entries), HISTORY_UNKNOWN);

    // Existing read-lease survives and reads exact supplied bytes!
    let raw = read_all(tok);
    let (read_tok, read_h, read_p, parsed) = decode_bundle(&raw);
    assert_eq!((read_tok, read_h, read_p), (tok, h, p));
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].bytes, payload_bytes);
    assert_eq!(parsed[0].ref_metadata, b"dim-ref");

    // Draining the lease frees the bundle once.
    assert_eq!(narwhal_history_table_bundles_release_v1(tok), OK);
    assert_eq!(bundle_stats(), (live0, freed0 + 1, double0));
    assert_eq!(
        unsafe { narwhal_history_table_bundles_read_v1(tok, null_mut(), 0) },
        -(ABSENT as i64)
    );
}

#[test]
fn foreign_unknown_payload_and_duplicate_attach_refuse() {
    let _serial = serial();
    let h1 = create_history(4);
    let h2 = create_history(4);
    let p1 = register_payload(h1);
    let p2 = register_payload(h2);
    let bare = register_payload(h1);

    let entries = [make_entry(
        TABLE_KIND_LAYER,
        80,
        0,
        0,
        UUID_0,
        b"layer-0",
        b"",
    )];

    // Foreign payload: p2 belongs to h2, not h1.
    assert_eq!(attach_entries(h1, p2, &entries), PAYLOAD_UNKNOWN);
    // Unknown history / unknown payload.
    assert_eq!(attach_entries(u64::MAX, p1, &entries), HISTORY_UNKNOWN);
    assert_eq!(attach_entries(h1, 999_999_999, &entries), PAYLOAD_UNKNOWN);

    let mut tok = SENTINEL;
    assert_eq!(
        unsafe { narwhal_history_table_bundles_acquire_v1(h1, p2, &mut tok) },
        PAYLOAD_UNKNOWN
    );
    assert_eq!(
        unsafe { narwhal_history_table_bundles_acquire_v1(h1, bare, &mut tok) },
        NO_BUNDLES
    );
    assert_eq!(tok, SENTINEL);

    // Valid attach, then duplicate attach refuses EXISTS without mutating original.
    assert_eq!(attach_entries(h1, p1, &entries), OK);
    let replacement = [make_entry(
        TABLE_KIND_LAYER,
        80,
        0,
        0,
        UUID_0,
        b"overwrite",
        b"",
    )];
    assert_eq!(attach_entries(h1, p1, &replacement), EXISTS);

    let lease = acquire_ok(h1, p1);
    let (_, _, _, parsed) = decode_bundle(&read_all(lease));
    assert_eq!(parsed[0].bytes, b"layer-0");
    assert_eq!(narwhal_history_table_bundles_release_v1(lease), OK);

    // Unused payload drop cleans up its attached bundle.
    let (live0, freed0, double0) = bundle_stats();
    history_ok(json!({"op":"drop_payload","history":h1,"payload":p1}));
    assert_eq!(bundle_stats(), (live0 - 1, freed0 + 1, double0));

    history_ok(json!({"op":"close","history":h1}));
    history_ok(json!({"op":"close","history":h2}));
}

#[test]
fn malformed_abi_spans_utf8_duplicates_alignment_and_aliasing_refuse() {
    let _serial = serial();
    let h = create_history(4);
    let p = register_payload(h);

    let valid_entry = make_entry(TABLE_KIND_LAYER, 80, 0, 0, UUID_0, b"abc", b"meta");
    let nil_uuid = make_entry(TABLE_KIND_LAYER, 80, 0, 0, [0u8; 16], b"abc", b"");
    let dup_uuid_0 = make_entry(TABLE_KIND_LAYER, 80, 0, 0, UUID_0, b"a", b"");
    let dup_uuid_1 = make_entry(TABLE_KIND_LAYER, 80, 1, 0, UUID_0, b"b", b"");
    let dup_idx_0 = make_entry(TABLE_KIND_LAYER, 80, 0, 0, UUID_0, b"a", b"");
    let dup_idx_1 = make_entry(TABLE_KIND_LAYER, 80, 0, 0, UUID_1, b"b", b"");
    let bad_kind = make_entry(999, 80, 0, 0, UUID_0, b"a", b"");
    let bad_family = make_entry(TABLE_KIND_LAYER, 0, 0, 0, UUID_0, b"a", b"");
    let bad_flags = make_entry(TABLE_KIND_LAYER, 80, 0, 2, UUID_0, b"a", b"");
    let deleted_with_bytes = make_entry(TABLE_KIND_LAYER, 80, 0, FLAG_DELETED, UUID_0, b"a", b"");
    let bad_utf8 = make_entry(
        TABLE_KIND_LAYER,
        80,
        0,
        0,
        UUID_0,
        b"a",
        &[0xFF, 0xFE, 0x80],
    );

    let mut bad_entry_abi = valid_entry;
    bad_entry_abi.abi_version = 2;
    let mut bad_entry_size = valid_entry;
    bad_entry_size.record_size = 71;
    let mut null_bytes_nonzero = valid_entry;
    null_bytes_nonzero.bytes = null();
    null_bytes_nonzero.bytes_len = 3;

    // Request-level malformed cases.
    unsafe {
        assert_eq!(narwhal_history_table_bundles_attach_v1(null()), INVALID);
        let tok = SENTINEL;
        assert_eq!(
            narwhal_history_table_bundles_acquire_v1(h, p, null_mut()),
            INVALID
        );
        assert_eq!(tok, SENTINEL);

        let mut req = TableBundleAttachV1 {
            abi_version: 2,
            record_size: 48,
            history: h,
            payload: p,
            entries: &valid_entry,
            entry_count: 1,
            entries_byte_len: 72,
        };
        assert_eq!(narwhal_history_table_bundles_attach_v1(&req), INVALID);

        req.abi_version = 1;
        req.record_size = 47;
        assert_eq!(narwhal_history_table_bundles_attach_v1(&req), INVALID);

        req.record_size = 48;
        req.entries_byte_len = 71;
        assert_eq!(narwhal_history_table_bundles_attach_v1(&req), INVALID);

        req.entries_byte_len = 72;
        req.entries = null();
        assert_eq!(narwhal_history_table_bundles_attach_v1(&req), INVALID);

        // Count overflow.
        req.entry_count = u64::MAX / 72 + 1;
        req.entries_byte_len = 0;
        assert_eq!(narwhal_history_table_bundles_attach_v1(&req), LIMIT);

        // Wrapping span.
        req.entry_count = 1;
        req.entries_byte_len = 72;
        req.entries = (usize::MAX - 7) as *const TableBundleEntryV1;
        assert_eq!(narwhal_history_table_bundles_attach_v1(&req), INVALID);

        // Misaligned request pointer.
        #[repr(align(8))]
        struct Aligned([u8; 64]);
        let mut buf = Aligned([0u8; 64]);
        let req_ok = TableBundleAttachV1 {
            abi_version: 1,
            record_size: 48,
            history: h,
            payload: p,
            entries: &valid_entry,
            entry_count: 1,
            entries_byte_len: 72,
        };
        std::ptr::write_unaligned(
            buf.0.as_mut_ptr().add(1).cast::<TableBundleAttachV1>(),
            req_ok,
        );
        assert_eq!(
            narwhal_history_table_bundles_attach_v1(
                buf.0.as_ptr().add(1).cast::<TableBundleAttachV1>()
            ),
            INVALID
        );

        // Misaligned token output pointer in acquire_v1 (no write!).
        let mut out_buf = Aligned([0u8; 64]);
        std::ptr::copy_nonoverlapping(
            SENTINEL.to_le_bytes().as_ptr(),
            out_buf.0.as_mut_ptr().add(1),
            8,
        );
        assert_eq!(
            narwhal_history_table_bundles_acquire_v1(
                h,
                p,
                out_buf.0.as_mut_ptr().add(1).cast::<u64>()
            ),
            INVALID
        );
        assert_eq!(
            std::ptr::read_unaligned(out_buf.0.as_ptr().add(1).cast::<u64>()),
            SENTINEL
        );
        assert_eq!(tok, SENTINEL);
    }

    // Entry-level malformed cases.
    for bad in [
        vec![nil_uuid],
        vec![dup_uuid_0, dup_uuid_1],
        vec![dup_idx_0, dup_idx_1],
        vec![bad_kind],
        vec![bad_family],
        vec![bad_flags],
        vec![deleted_with_bytes],
        vec![bad_utf8],
        vec![bad_entry_abi],
        vec![bad_entry_size],
        vec![null_bytes_nonzero],
    ] {
        assert_eq!(attach_entries(h, p, &bad), INVALID);
    }

    // Empty bundle (entry_count == 0) is valid and still leaves payload clean.
    assert_eq!(attach_entries(h, p, &[]), OK);
    let tok = acquire_ok(h, p);
    let (rtok, rh, rp, parsed) = decode_bundle(&read_all(tok));
    assert_eq!((rtok, rh, rp), (tok, h, p));
    assert!(parsed.is_empty());
    assert_eq!(narwhal_history_table_bundles_release_v1(tok), OK);

    history_ok(json!({"op":"close","history":h}));
}

#[test]
fn master_store_captures_stay_independent_and_concurrent_leases_drain_cleanly() {
    let _serial = serial();
    assert_eq!(narwhal_master_store_clear_v1(), OK);
    let (live0, freed0, double0) = bundle_stats();

    let h = create_history(4);
    let p = register_payload(h);
    let _r = commit_step(h, "both-masters-and-tables", p);

    let (mut generation, mut sha) = (0u64, [0u8; 32]);
    let data = b"exact-occt-bintools-bytes";
    unsafe {
        assert_eq!(
            narwhal_master_store_put_v1(
                b"m-690".as_ptr(),
                5,
                data.as_ptr(),
                data.len(),
                b"TopoDS_Solid".as_ptr(),
                12,
                &mut generation,
                sha.as_mut_ptr(),
            ),
            OK
        );
    }
    history_ok(json!({"op":"take_masters","history":h,"payload":p}));

    let (mut entries_before, mut snaps_before, mut bytes_before) = (0u64, 0u64, 0u64);
    unsafe {
        assert_eq!(
            narwhal_master_store_stats_v1(
                &mut entries_before,
                &mut snaps_before,
                &mut bytes_before
            ),
            OK
        );
    }

    let table_bytes = b"concurrent-table-archive";
    let entries = [make_entry(
        TABLE_KIND_LAYER,
        80,
        0,
        0,
        UUID_0,
        table_bytes,
        b"layer0",
    )];
    assert_eq!(attach_entries(h, p, &entries), OK);

    // Master store stats untouched by table bundle attach.
    let (mut entries_after, mut snaps_after, mut bytes_after) = (0u64, 0u64, 0u64);
    unsafe {
        assert_eq!(
            narwhal_master_store_stats_v1(&mut entries_after, &mut snaps_after, &mut bytes_after),
            OK
        );
    }
    assert_eq!(
        (entries_before, snaps_before, bytes_before),
        (entries_after, snaps_after, bytes_after)
    );

    // Concurrent acquire/read/release across threads while main thread closes history.
    let barrier = Arc::new(Barrier::new(5));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            let mut tok = 0u64;
            let st = unsafe { narwhal_history_table_bundles_acquire_v1(h, p, &mut tok) };
            if st == OK {
                let raw = read_all(tok);
                let (_, _, _, parsed) = decode_bundle(&raw);
                assert_eq!(parsed.len(), 1);
                assert_eq!(parsed[0].bytes, table_bytes);
                assert_eq!(narwhal_history_table_bundles_release_v1(tok), OK);
            } else {
                assert_eq!(st, HISTORY_UNKNOWN);
            }
        }));
    }
    barrier.wait();
    history_ok(json!({"op":"close","history":h}));
    for handle in handles {
        handle.join().unwrap();
    }

    assert_eq!(bundle_stats(), (live0, freed0 + 1, double0));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}
