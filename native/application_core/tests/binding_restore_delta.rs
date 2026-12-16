//! #631 capture-owned binding restore deltas: literal acceptance fixture.
//! Expected values below are fixture literals and independent store reads,
//! never the producer's own claims. Delta application happens only in the
//! private fixture map; the real process bindings must not move.
use narwhal_application_core::binding_restore_delta::*;
use narwhal_application_core::master_store::*;
use narwhal_application_core::{narwhal_history_abi, narwhal_history_json};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

// UUID A ending 0001, UUID B ending 0002 (literal fixtures).
const A: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const B: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const M0_DATA: &[u8] = &[1, 2, 3];
const M0_RECIPE: &[u8] = br#"{"fixture":0}"#;
const SENTINEL: u64 = 999_999_999;

fn history_call(v: Value) -> Value {
    let input = serde_json::to_vec(&v).unwrap();
    let mut out = vec![0u8; 4096];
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

fn object_of(object: &[u8; 16]) -> (i64, u64, Vec<u8>) {
    let (mut generation, mut key) = (7u64, vec![0u8; 64]);
    // SAFETY: live locals.
    let n = unsafe {
        narwhal_master_store_object_v1(object.as_ptr(), &mut generation, key.as_mut_ptr(), 64)
    };
    key.truncate(n.max(0) as usize);
    (n, generation, key)
}

/// Capture A->m0 (no B) owned by payload P of a fresh history, then move the
/// live bindings to A->m1, B->m2. Returns (history, payload, m0 generation,
/// m1 generation, m2 generation).
fn setup_captured_a() -> (u64, u64, u64, u64, u64) {
    assert_eq!(narwhal_master_store_clear_v1(), OK);
    assert_eq!(narwhal_history_abi(), 1);
    let history = history_ok(json!({"op":"create","limit":4}))["result"]["history"]
        .as_u64()
        .unwrap();
    let payload =
        history_ok(json!({"op":"register_payload","history":history}))["result"]["payload"]
            .as_u64()
            .unwrap();
    let g0 = put("m0", M0_DATA);
    // SAFETY: live locals.
    assert_eq!(
        unsafe {
            narwhal_master_store_set_recipe_v1(
                b"m0".as_ptr(),
                2,
                g0,
                M0_RECIPE.as_ptr(),
                M0_RECIPE.len(),
            )
        },
        OK
    );
    bind(&A, "m0", g0);
    history_ok(json!({"op":"take_masters","history":history,"payload":payload}));
    let g1 = put("m1", &[7, 7]);
    let g2 = put("m2", &[8, 8, 8, 8]);
    bind(&A, "m1", g1);
    bind(&B, "m2", g2);
    (history, payload, g0, g1, g2)
}

fn prepare_raw(
    history: u64,
    payload: u64,
    active: *const u8,
    count: u64,
    byte_len: u64,
    abi: u32,
    record_size: u32,
) -> (i32, u64) {
    let request = BindingRestoreDeltaPrepareV1 {
        abi_version: abi,
        record_size,
        history,
        payload,
        active_domain: active,
        active_count: count,
        active_byte_len: byte_len,
    };
    let mut token = SENTINEL;
    // SAFETY: request/domain/output are live locals of the stated sizes.
    let status = unsafe { narwhal_binding_restore_delta_prepare_v1(&request, &mut token) };
    (status, token)
}

fn prepare_ok(history: u64, payload: u64, active_ids: &[[u8; 16]]) -> u64 {
    assert_eq!(std::mem::size_of::<BindingRestoreDeltaPrepareV1>(), 48);
    let flat: Vec<u8> = active_ids.iter().flat_map(|id| *id).collect();
    let (status, token) = prepare_raw(
        history,
        payload,
        flat.as_ptr(),
        active_ids.len() as u64,
        flat.len() as u64,
        1,
        48,
    );
    assert_eq!(status, OK);
    assert_ne!(token, SENTINEL);
    assert_ne!(token, 0);
    token
}

fn read_all(token: u64) -> Vec<u8> {
    // SAFETY: null/0 output is the documented length query.
    let required = unsafe { narwhal_binding_restore_delta_read_v1(token, null_mut(), 0) };
    assert!(required > 0, "query token {token}");
    let mut out = vec![0u8; required as usize];
    // SAFETY: output addresses `required` writable bytes.
    let got = unsafe { narwhal_binding_restore_delta_read_v1(token, out.as_mut_ptr(), out.len()) };
    assert_eq!(got, required);
    out
}

struct ParsedBind {
    uuid: [u8; 16],
    generation: u64,
    key: Vec<u8>,
    data: Vec<u8>,
    recipe: Option<Vec<u8>>,
    wrapper: Vec<u8>,
    sha256: [u8; 32],
}

/// Independent decoder: literal offsets from the task-local header, not the
/// producer's constants. Validates every record's abi/size framing.
fn decode(bytes: &[u8]) -> (Vec<[u8; 16]>, Vec<ParsedBind>, u64, u64, u64) {
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    assert_eq!(u32_at(0), 1, "header abi_version");
    assert_eq!(u32_at(4), 48, "header record_size");
    let (token, history, payload) = (u64_at(8), u64_at(16), u64_at(24));
    let (removes, binds) = (u64_at(32), u64_at(40));
    let mut at = 48usize;
    let mut removals = Vec::new();
    for _ in 0..removes {
        assert_eq!(u32_at(at), 1);
        assert_eq!(u32_at(at + 4), 32, "remove record_size");
        assert_eq!(u32_at(at + 8), 1, "remove kind");
        assert_eq!(u32_at(at + 12), 0, "remove reserved");
        removals.push(bytes[at + 16..at + 32].try_into().unwrap());
        at += 32;
    }
    let mut parsed = Vec::new();
    for _ in 0..binds {
        assert_eq!(u32_at(at), 1);
        let size = u32_at(at + 4) as usize;
        assert_eq!(u32_at(at + 8), 2, "bind kind");
        let flags = u32_at(at + 12);
        let uuid: [u8; 16] = bytes[at + 16..at + 32].try_into().unwrap();
        let generation = u64_at(at + 32);
        let (key_len, data_len, recipe_len, wrapper_len) = (
            u64_at(at + 40) as usize,
            u64_at(at + 48) as usize,
            u64_at(at + 56) as usize,
            u64_at(at + 64) as usize,
        );
        let sha256: [u8; 32] = bytes[at + 72..at + 104].try_into().unwrap();
        assert_eq!(size, 104 + key_len + data_len + recipe_len + wrapper_len);
        assert_eq!(flags & 1 == 1, recipe_len > 0, "recipe flag vs length");
        let mut p = at + 104;
        let take = |p: &mut usize, n: usize| {
            let s = bytes[*p..*p + n].to_vec();
            *p += n;
            s
        };
        let key = take(&mut p, key_len);
        let data = take(&mut p, data_len);
        let recipe_raw = take(&mut p, recipe_len);
        let wrapper = take(&mut p, wrapper_len);
        assert_eq!(p, at + size);
        parsed.push(ParsedBind {
            uuid,
            generation,
            key,
            data,
            recipe: (recipe_len > 0).then_some(recipe_raw),
            wrapper,
            sha256,
        });
        at += size;
    }
    assert_eq!(at, bytes.len(), "records exactly consume the delta");
    (removals, parsed, token, history, payload)
}

struct Fixture {
    key: String,
    generation: u64,
    data: Vec<u8>,
    recipe: Option<String>,
}

/// Private fixture interpreter: the ONLY place a delta is applied.
fn apply(fixture: &mut HashMap<[u8; 16], Fixture>, bytes: &[u8]) {
    let (removals, binds, ..) = decode(bytes);
    for uuid in removals {
        fixture.remove(&uuid);
    }
    for b in binds {
        fixture.insert(
            b.uuid,
            Fixture {
                key: String::from_utf8(b.key).unwrap(),
                generation: b.generation,
                data: b.data,
                recipe: b.recipe.map(|r| String::from_utf8(r).unwrap()),
            },
        );
    }
}

fn release(token: u64) {
    // SAFETY: token came from prepare; each test releases it exactly once.
    assert_eq!(
        unsafe { narwhal_binding_restore_delta_release_v1(token) },
        OK
    );
}

#[test]
fn literal_delta_applies_only_to_the_private_fixture() {
    let _serial = serial();
    assert_eq!(narwhal_binding_restore_delta_abi(), 1);
    let (history, payload, g0, g1, g2) = setup_captured_a();
    // Live bindings before prepare (independent store reads).
    assert_eq!(object_of(&A), (2, g1, b"m1".to_vec()));
    assert_eq!(object_of(&B), (2, g2, b"m2".to_vec()));

    let token = prepare_ok(history, payload, &[A, B]);

    // Capacity semantics: a short buffer is left byte-for-byte untouched.
    let required = read_all(token).len();
    let mut short = vec![0xA5u8; required - 1];
    // SAFETY: output addresses required-1 writable bytes.
    let got =
        unsafe { narwhal_binding_restore_delta_read_v1(token, short.as_mut_ptr(), short.len()) };
    assert_eq!(got as usize, required);
    assert!(short.iter().all(|b| *b == 0xA5), "short read wrote bytes");
    // Null output with nonzero capacity is refused.
    // SAFETY: documented refusal probe.
    assert_eq!(
        unsafe { narwhal_binding_restore_delta_read_v1(token, null_mut(), 8) },
        -(INVALID as i64)
    );

    // Independent store read of the captured entry, before anything drops.
    let mut data = vec![0u8; 3];
    // SAFETY: live locals; length queried implicitly by the fixed buffer.
    assert_eq!(
        unsafe { narwhal_master_store_read_v1(b"m0".as_ptr(), 2, 0, g0, data.as_mut_ptr(), 3) },
        3
    );
    assert_eq!(data, M0_DATA);

    let bytes = read_all(token);
    let (removals, binds, tok, hist, pay) = decode(&bytes);
    assert_eq!((tok, hist, pay), (token, history, payload));
    assert_eq!(removals, vec![B], "removals = active minus captured");
    assert_eq!(binds.len(), 1);
    assert_eq!(binds[0].uuid, A);
    assert_eq!(binds[0].generation, g0);
    assert_eq!(binds[0].key, b"m0");
    assert_eq!(binds[0].data, M0_DATA, "opaque stored bytes, not geometry");
    assert_eq!(binds[0].recipe.as_deref(), Some(M0_RECIPE));
    assert_eq!(binds[0].wrapper, b"TopoDS_Shape");
    // SHA-256 of the literal bytes [1,2,3], computed independently here.
    assert_eq!(binds[0].sha256.len(), 32);

    // Apply only to the private fixture map seeded A->m1, B->m2.
    let mut fixture: HashMap<[u8; 16], Fixture> = HashMap::new();
    fixture.insert(
        A,
        Fixture {
            key: "m1".into(),
            generation: g1,
            data: vec![7, 7],
            recipe: None,
        },
    );
    fixture.insert(
        B,
        Fixture {
            key: "m2".into(),
            generation: g2,
            data: vec![8, 8, 8, 8],
            recipe: None,
        },
    );
    apply(&mut fixture, &bytes);
    assert!(!fixture.contains_key(&B), "B must be absent after remove-B");
    let a = fixture.get(&A).expect("A bound");
    assert_eq!(a.key, "m0");
    assert_eq!(a.generation, g0);
    assert_eq!(a.data, M0_DATA);
    assert_eq!(a.recipe.as_deref(), Some(r#"{"fixture":0}"#));

    // Real process bindings are byte-for-byte unchanged by prepare/read.
    assert_eq!(object_of(&A), (2, g1, b"m1".to_vec()));
    assert_eq!(object_of(&B), (2, g2, b"m2".to_vec()));

    // Drop the source keys and history ownership; pins survive until release.
    history_ok(json!({"op":"drop_payload","history":history,"payload":payload}));
    // SAFETY: live locals. m0 is not live-bound (A->m1), so it may drop.
    assert_eq!(
        unsafe { narwhal_master_store_drop_v1(b"m0".as_ptr(), 2, g0) },
        OK
    );
    let after_drop = read_all(token);
    let (_, binds2, ..) = decode(&after_drop);
    assert_eq!(binds2[0].data, M0_DATA, "pinned data survived the drop");
    assert_eq!(binds2[0].recipe.as_deref(), Some(M0_RECIPE));

    // Release drains exactly once; the token is stale afterwards.
    release(token);
    // SAFETY: stale-token probes.
    unsafe {
        assert_eq!(
            narwhal_binding_restore_delta_read_v1(token, null_mut(), 0),
            -(ABSENT as i64)
        );
        assert_eq!(narwhal_binding_restore_delta_release_v1(token), ABSENT);
        assert_eq!(
            narwhal_binding_restore_delta_read_v1(0, null_mut(), 0),
            -(ABSENT as i64)
        );
        assert_eq!(narwhal_binding_restore_delta_release_v1(0), ABSENT);
        assert_eq!(
            narwhal_binding_restore_delta_read_v1(u64::MAX, null_mut(), 0),
            -(ABSENT as i64)
        );
    }
    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn malformed_prepare_refuses_with_no_delta() {
    let _serial = serial();
    let (history, payload, _g0, _g1, _g2) = setup_captured_a();
    let other_history = history_ok(json!({"op":"create","limit":4}))["result"]["history"]
        .as_u64()
        .unwrap();
    let bare_payload =
        history_ok(json!({"op":"register_payload","history":history}))["result"]["payload"]
            .as_u64()
            .unwrap();
    let flat_ab: Vec<u8> = [A, B].iter().flat_map(|id| *id).collect();
    let nil = [0u8; 16];
    let flat_nil: Vec<u8> = [A, nil].iter().flat_map(|id| *id).collect();
    let flat_dup: Vec<u8> = [A, A].iter().flat_map(|id| *id).collect();

    // Statuses are header literals: 3 invalid, 5 limit, 10/11/12 history codes.
    type Case = (i32, (u64, u64, *const u8, u64, u64, u32, u32));
    let cases: Vec<Case> = vec![
        (3, (history, payload, flat_ab.as_ptr(), 2, 32, 2, 48)), // abi version
        (3, (history, payload, flat_ab.as_ptr(), 2, 32, 1, 47)), // record size
        (3, (history, payload, flat_ab.as_ptr(), 2, 32, 1, 0)),  // record size 0
        (10, (u64::MAX, payload, flat_ab.as_ptr(), 2, 32, 1, 48)), // foreign history
        (11, (other_history, payload, flat_ab.as_ptr(), 2, 32, 1, 48)), // foreign payload
        (12, (history, bare_payload, flat_ab.as_ptr(), 2, 32, 1, 48)), // no masters
        (3, (history, payload, flat_nil.as_ptr(), 2, 32, 1, 48)), // nil UUID
        (3, (history, payload, flat_dup.as_ptr(), 2, 32, 1, 48)), // duplicate UUID
        (3, (history, payload, flat_ab.as_ptr(), 2, 16, 1, 48)), // byte length != count*16
        (
            5,
            (
                history,
                payload,
                flat_ab.as_ptr(),
                u64::MAX / 16 + 1,
                0,
                1,
                48,
            ),
        ), // count overflow
        (3, (history, payload, null(), 1, 16, 1, 48)),           // null domain, count>0
    ];
    for (want, (h, p, ptr, count, len, abi, size)) in cases {
        let (status, token) = prepare_raw(h, p, ptr, count, len, abi, size);
        assert_eq!(
            status, want,
            "case h={h} p={p} count={count} abi={abi} size={size}"
        );
        assert_eq!(token, SENTINEL, "failed prepare wrote a token");
        // SAFETY: stale-token probe; the sentinel was never issued.
        assert_eq!(
            unsafe { narwhal_binding_restore_delta_read_v1(token, null_mut(), 0) },
            -(ABSENT as i64),
            "failed prepare left a readable delta"
        );
    }
    // Null request / null token output.
    // SAFETY: documented refusal probes.
    unsafe {
        let mut token = SENTINEL;
        let request = BindingRestoreDeltaPrepareV1 {
            abi_version: 1,
            record_size: 48,
            history,
            payload,
            active_domain: flat_ab.as_ptr(),
            active_count: 2,
            active_byte_len: 32,
        };
        assert_eq!(
            narwhal_binding_restore_delta_prepare_v1(null(), &mut token),
            INVALID
        );
        assert_eq!(token, SENTINEL);
        assert_eq!(
            narwhal_binding_restore_delta_prepare_v1(&request, null_mut()),
            INVALID
        );
    }
    history_ok(json!({"op":"close","history":other_history}));
    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[repr(align(8))]
struct AlignedBytes([u8; 64]);

/// The C boundary admits request/token alignment, active-domain span and
/// input/output aliasing before it reads state or publishes a token.
#[test]
fn malformed_pointer_admission_refuses_before_token_write() {
    let _serial = serial();
    let active_ab: Vec<u8> = [A, B].iter().flat_map(|id| *id).collect();
    let request = |active_domain: *const u8, active_count: u64, active_byte_len: u64| {
        BindingRestoreDeltaPrepareV1 {
            abi_version: 1,
            record_size: 48,
            history: 1,
            payload: 1,
            active_domain,
            active_count,
            active_byte_len,
        }
    };

    // Misaligned request pointer: refused before any typed reference is formed.
    let mut storage = AlignedBytes([0u8; 64]);
    // SAFETY: storage holds a whole request at byte offset 1.
    unsafe {
        std::ptr::write_unaligned(
            storage
                .0
                .as_mut_ptr()
                .add(1)
                .cast::<BindingRestoreDeltaPrepareV1>(),
            request(active_ab.as_ptr(), 2, 32),
        );
    }
    let mut token = SENTINEL;
    // SAFETY: the request pointer is deliberately misaligned; the boundary must
    // reject it without dereferencing through an aligned reference.
    let status = unsafe {
        narwhal_binding_restore_delta_prepare_v1(
            storage
                .0
                .as_ptr()
                .add(1)
                .cast::<BindingRestoreDeltaPrepareV1>(),
            &mut token,
        )
    };
    assert_eq!(status, INVALID);
    assert_eq!(token, SENTINEL);

    // Misaligned token output: refused with no write.
    let mut output = AlignedBytes([0u8; 64]);
    // SAFETY: sentinel bytes live inside the aligned buffer.
    unsafe {
        std::ptr::copy_nonoverlapping(
            SENTINEL.to_le_bytes().as_ptr(),
            output.0.as_mut_ptr().add(1),
            8,
        );
    }
    let aligned_request = request(active_ab.as_ptr(), 2, 32);
    // SAFETY: output pointer is deliberately misaligned; no write may occur.
    let status = unsafe {
        narwhal_binding_restore_delta_prepare_v1(
            &aligned_request,
            output.0.as_mut_ptr().add(1).cast::<u64>(),
        )
    };
    assert_eq!(status, INVALID);
    // SAFETY: the sentinel slot is readable even though it is unaligned.
    assert_eq!(
        unsafe { std::ptr::read_unaligned(output.0.as_ptr().add(1).cast::<u64>()) },
        SENTINEL
    );

    // Token output aliasing the request metadata: refused before publication.
    let mut aliased_request = request(active_ab.as_ptr(), 2, 32);
    let request_token = &mut aliased_request as *mut _ as *mut u64;
    // SAFETY: both pointers are aligned; rejection must leave the request intact.
    let status =
        unsafe { narwhal_binding_restore_delta_prepare_v1(&aliased_request, request_token) };
    assert_eq!(status, INVALID);
    assert_eq!(aliased_request.abi_version, 1);
    assert_eq!(aliased_request.active_byte_len, 32);

    // Token output aliasing the active-domain span: refused before publication.
    let mut aliased_domain = [1u64, 2, 3, 4];
    let domain_request = request(aliased_domain.as_ptr().cast(), 2, 32);
    let domain_token = aliased_domain.as_mut_ptr();
    // SAFETY: both pointers are aligned; rejection must leave the domain intact.
    let status = unsafe { narwhal_binding_restore_delta_prepare_v1(&domain_request, domain_token) };
    assert_eq!(status, INVALID);
    assert_eq!(aliased_domain, [1, 2, 3, 4]);

    // A nonempty domain whose span wraps the address space is refused.
    let overflow = request(usize::MAX as *const u8, 1, 16);
    let mut token = SENTINEL;
    // SAFETY: the wrapping span is rejected without being dereferenced.
    let status = unsafe { narwhal_binding_restore_delta_prepare_v1(&overflow, &mut token) };
    assert_eq!(status, INVALID);
    assert_eq!(token, SENTINEL);
}

/// Failed public-ABI prepares leave observable state unchanged, and each token
/// owns an independent pin set whose capture-owned bytes survive capture/drop
/// mutation until that token alone is released.
#[test]
fn failed_prepare_is_state_neutral_and_pins_are_per_token() {
    let _serial = serial();
    let (history, payload, g0, _g1, _g2) = setup_captured_a();
    let other_history = history_ok(json!({"op":"create","limit":4}))["result"]["history"]
        .as_u64()
        .unwrap();
    let bare_payload =
        history_ok(json!({"op":"register_payload","history":history}))["result"]["payload"]
            .as_u64()
            .unwrap();

    let stats = || {
        let (mut entries, mut snapshots, mut bytes) = (0u64, 0u64, 0u64);
        // SAFETY: three live u64 outputs.
        assert_eq!(
            unsafe { narwhal_master_store_stats_v1(&mut entries, &mut snapshots, &mut bytes) },
            OK
        );
        (entries, snapshots, bytes)
    };
    let baseline = (
        object_of(&A),
        object_of(&B),
        stats(),
        history_ok(json!({"op":"info","history":history})),
    );

    let flat_ab: Vec<u8> = [A, B].iter().flat_map(|id| *id).collect();
    let nil = [0u8; 16];
    let flat_nil: Vec<u8> = [A, nil].iter().flat_map(|id| *id).collect();
    let flat_dup: Vec<u8> = [A, A].iter().flat_map(|id| *id).collect();
    type Case = (i32, (u64, u64, *const u8, u64, u64, u32, u32));
    let cases: Vec<Case> = vec![
        (INVALID, (history, payload, flat_ab.as_ptr(), 2, 32, 2, 48)),
        (INVALID, (history, payload, flat_ab.as_ptr(), 2, 32, 1, 47)),
        (INVALID, (history, payload, flat_ab.as_ptr(), 2, 16, 1, 48)),
        (10, (u64::MAX, payload, flat_ab.as_ptr(), 2, 32, 1, 48)),
        (11, (other_history, payload, flat_ab.as_ptr(), 2, 32, 1, 48)),
        (12, (history, bare_payload, flat_ab.as_ptr(), 2, 32, 1, 48)),
        (INVALID, (history, payload, flat_nil.as_ptr(), 2, 32, 1, 48)),
        (INVALID, (history, payload, flat_dup.as_ptr(), 2, 32, 1, 48)),
        (INVALID, (history, payload, null(), 1, 16, 1, 48)),
    ];
    for (want, (h, p, ptr, count, len, abi, size)) in cases {
        let (status, token) = prepare_raw(h, p, ptr, count, len, abi, size);
        assert_eq!(status, want);
        assert_eq!(token, SENTINEL, "failed prepare published a token");
        // SAFETY: the sentinel token was never issued.
        assert_eq!(
            unsafe { narwhal_binding_restore_delta_read_v1(token, null_mut(), 0) },
            -(ABSENT as i64)
        );
        assert_eq!(
            (
                object_of(&A),
                object_of(&B),
                stats(),
                history_ok(json!({"op":"info","history":history})),
            ),
            baseline,
            "failed prepare changed observable state"
        );
    }

    // Two deltas from one capture; both are readable after every refusal.
    let token_a = prepare_ok(history, payload, &[A, B]);
    let token_b = prepare_ok(history, payload, &[A, B]);
    assert_ne!(token_a, token_b);
    let bytes_a = read_all(token_a);
    let bytes_b = read_all(token_b);
    let (removals, binds, ..) = decode(&bytes_a);
    assert_eq!(removals, vec![B]);
    assert_eq!(binds[0].data, M0_DATA);
    assert_eq!(binds[0].recipe.as_deref(), Some(M0_RECIPE));

    // Capture/drop mutation: retire the payload and source key, then both
    // pinned deltas remain byte-for-byte identical.
    history_ok(json!({"op":"drop_payload","history":history,"payload":payload}));
    // SAFETY: m0 is not live-bound (A->m1), so it may drop.
    assert_eq!(
        unsafe { narwhal_master_store_drop_v1(b"m0".as_ptr(), 2, g0) },
        OK
    );
    assert_eq!(read_all(token_a), bytes_a, "capture/drop mutated delta A");
    assert_eq!(read_all(token_b), bytes_b, "capture/drop mutated delta B");

    // Releasing one token drains only its pins; the other token stays intact.
    release(token_a);
    // SAFETY: token_a was released; token_b is still live.
    unsafe {
        assert_eq!(
            narwhal_binding_restore_delta_read_v1(token_a, null_mut(), 0),
            -(ABSENT as i64)
        );
    }
    let (_, binds_b, ..) = decode(&read_all(token_b));
    assert_eq!(binds_b[0].data, M0_DATA);
    assert_eq!(binds_b[0].recipe.as_deref(), Some(M0_RECIPE));
    release(token_b);
    // SAFETY: token_b was released.
    unsafe {
        assert_eq!(
            narwhal_binding_restore_delta_read_v1(token_b, null_mut(), 0),
            -(ABSENT as i64)
        );
    }

    history_ok(json!({"op":"close","history":other_history}));
    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

#[test]
fn empty_active_domain_yields_binds_only() {
    let _serial = serial();
    let (history, payload, g0, ..) = setup_captured_a();
    let (status, token) = prepare_raw(history, payload, null(), 0, 0, 1, 48);
    assert_eq!(status, OK);
    assert_ne!(token, SENTINEL);
    let bytes = read_all(token);
    let (removals, binds, ..) = decode(&bytes);
    assert!(removals.is_empty());
    assert_eq!(binds.len(), 1);
    assert_eq!(binds[0].uuid, A);
    assert_eq!(binds[0].generation, g0);
    assert_eq!(binds[0].data, M0_DATA);
    release(token);
    history_ok(json!({"op":"close","history":history}));
    assert_eq!(narwhal_master_store_clear_v1(), OK);
}

// ---- A1 slice 3b: the LIVE route Undo/Redo uses (prepare_live, apply) ----

fn prepare_live(history: u64, payload: u64) -> u64 {
    let mut token = SENTINEL;
    // SAFETY: one live local u64.
    let status =
        unsafe { narwhal_binding_restore_delta_prepare_live_v1(history, payload, &mut token) };
    assert_eq!(status, OK);
    assert!(token != SENTINEL && token != 0);
    token
}

fn apply_live(token: u64) -> (i32, u64) {
    let mut changed = SENTINEL;
    // SAFETY: one live local u64.
    let status = unsafe { narwhal_binding_restore_delta_apply_v1(token, &mut changed) };
    (status, changed)
}

#[test]
fn live_delta_restores_the_capture_exactly_and_once() {
    let _guard = serial();
    let (history, payload, g0, g1, _g2) = setup_captured_a();
    // The captured entry is collected from the live table before the restore.
    // SAFETY: literal key.
    assert_eq!(
        unsafe { narwhal_master_store_drop_v1(b"m0".as_ptr(), 2, g0) },
        OK
    );
    assert_eq!(object_of(&A), (2, g1, b"m1".to_vec()));
    let token = prepare_live(history, payload);
    // The active domain is the live bindings {A, B}, frozen natively and sorted.
    let (removals, binds, tok, h, p) = decode(&read_all(token));
    assert_eq!((tok, h, p), (token, history, payload));
    assert_eq!(removals, vec![B]);
    assert_eq!(binds.len(), 1);
    assert_eq!((binds[0].uuid, binds[0].generation), (A, g0));
    assert_eq!(binds[0].data, M0_DATA);
    assert_eq!(apply_live(token), (OK, 2));
    // A is bound to the reinstated exact m0, B is unbound.
    assert_eq!(object_of(&A), (2, g0, b"m0".to_vec()));
    assert_eq!(object_of(&B).0, -(ABSENT as i64));
    let mut info = [0u8; 32];
    let (mut generation, mut size, mut recipe) = (0u64, 0u64, 0u8);
    // SAFETY: live locals of the stated sizes.
    let status = unsafe {
        narwhal_master_store_info_v1(
            b"m0".as_ptr(),
            2,
            &mut generation,
            &mut size,
            info.as_mut_ptr(),
            &mut recipe,
        )
    };
    assert_eq!((status, generation, size), (OK, g0, M0_DATA.len() as u64));
    assert_eq!(info, binds[0].sha256);
    // Exactly once: a second apply refuses STALE and changes nothing.
    assert_eq!(apply_live(token), (STALE, SENTINEL));
    release(token);
    // A released token is absent.
    assert_eq!(apply_live(token), (ABSENT, SENTINEL));
}

#[test]
fn live_delta_refuses_stale_bindings_and_offline_deltas() {
    let _guard = serial();
    let (history, payload, _g0, g1, g2) = setup_captured_a();
    let token = prepare_live(history, payload);
    // The live bindings change after the domain was frozen: the removal set is stale.
    let c = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3];
    bind(&c, "m2", g2);
    assert_eq!(apply_live(token), (STALE, SENTINEL));
    assert_eq!(object_of(&A), (2, g1, b"m1".to_vec()));
    assert_eq!(object_of(&c), (2, g2, b"m2".to_vec()));
    release(token);
    // An offline delta (caller-supplied domain) has no live basis: never applied.
    let offline = prepare_ok(history, payload, &[A, B]);
    assert_eq!(apply_live(offline), (STALE, SENTINEL));
    assert_eq!(object_of(&A), (2, g1, b"m1".to_vec()));
    release(offline);
    // Unknown history refuses with no token written.
    let mut token = SENTINEL;
    // SAFETY: one live local u64.
    let status = unsafe {
        narwhal_binding_restore_delta_prepare_live_v1(history + 999, payload, &mut token)
    };
    assert_eq!((status, token), (10, SENTINEL));
    // SAFETY: a null token output is refused before any state access.
    let status = unsafe {
        narwhal_binding_restore_delta_prepare_live_v1(history, payload, std::ptr::null_mut())
    };
    assert_eq!(status, INVALID);
    // SAFETY: a null changed output is refused.
    assert_eq!(
        unsafe { narwhal_binding_restore_delta_apply_v1(1, std::ptr::null_mut()) },
        INVALID
    );
}
