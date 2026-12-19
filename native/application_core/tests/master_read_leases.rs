// SPDX-License-Identifier: GPL-3.0-or-later
//! A1 exact-byte read-lease contracts (safe Rust API and C ABI callers).
//! Expected values come from literal byte fixtures and independent SHA-256
//! computation, never from the tested producer's own metadata claims.

use narwhal_application_core::master_read_leases::{
    self, ABI_VERSION, BUSY, CLOSED, DEFAULT_MAX_OPEN_LEASES, DEFAULT_MAX_PINNED_BYTES,
    MasterReadLeaseAcquireRequestV1, MasterReadLeaseInfoV1, MasterReadLeaseRangeRequestV1,
    MasterReadLeaseStatsV1, PART_DATA, PART_RECIPE, PART_WRAPPER, ReadLeaseRegistry,
    narwhal_master_read_leases_abi, narwhal_master_read_leases_acquire_v1,
    narwhal_master_read_leases_close_v1, narwhal_master_read_leases_info_v1,
    narwhal_master_read_leases_read_range_v1, narwhal_master_read_leases_release_v1,
    narwhal_master_read_leases_reopen_v1, narwhal_master_read_leases_stats_v1,
};
use narwhal_application_core::master_store::{
    ABSENT, GENERATION_MISMATCH, INVALID, LIMIT, OK, narwhal_master_store_clear_v1,
    narwhal_master_store_drop_v1, narwhal_master_store_put_v1, narwhal_master_store_set_recipe_v1,
};
use sha2::{Digest, Sha256};
use std::ptr::{null, null_mut};
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

struct LeaseTestScope {
    _guard: std::sync::MutexGuard<'static, ()>,
    tokens: Vec<u64>,
}

impl LeaseTestScope {
    fn enter() -> Self {
        let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut scope = Self {
            _guard: guard,
            tokens: Vec::new(),
        };
        scope.reset();
        scope
    }

    fn track(&mut self, token: u64) {
        self.tokens.push(token);
    }

    fn untrack(&mut self, token: u64) {
        if let Some(pos) = self.tokens.iter().position(|t| *t == token) {
            self.tokens.swap_remove(pos);
        }
    }

    fn reset(&mut self) {
        for tok in self.tokens.drain(..) {
            let _ = narwhal_master_read_leases_release_v1(tok);
        }
        assert_eq!(narwhal_master_read_leases_reopen_v1(), OK);
        assert_eq!(narwhal_master_store_clear_v1(), OK);
    }
}

impl Drop for LeaseTestScope {
    fn drop(&mut self) {
        for tok in self.tokens.drain(..) {
            let _ = narwhal_master_read_leases_release_v1(tok);
        }
        let _ = narwhal_master_read_leases_reopen_v1();
        let _ = narwhal_master_store_clear_v1();
    }
}

const SENTINEL_TOKEN: u64 = 0xDEAD_BEEF_CAFE_BABE;
const LITERAL_BYTES: [u8; 4] = [10, 20, 30, 40];
const LITERAL_WRAPPER: &[u8] = b"TopoDS_Shape";
const LITERAL_RECIPE_1: &[u8] = br#"{"fixture":1}"#;
const LITERAL_RECIPE_2: &[u8] = br#"{"fixture":2}"#;

fn put_master(key: &str, data: &[u8]) -> (u64, [u8; 32]) {
    let (mut generation, mut sha) = (0u64, [0u8; 32]);
    // SAFETY: all input/output buffers are live locals of the stated lengths.
    let status = unsafe {
        narwhal_master_store_put_v1(
            key.as_ptr(),
            key.len(),
            data.as_ptr(),
            data.len(),
            LITERAL_WRAPPER.as_ptr(),
            LITERAL_WRAPPER.len(),
            &mut generation,
            sha.as_mut_ptr(),
        )
    };
    assert_eq!(status, OK, "put_master {key}");
    (generation, sha)
}

fn set_recipe(key: &str, generation: u64, recipe: &[u8]) {
    // SAFETY: live locals of the stated lengths.
    let status = unsafe {
        narwhal_master_store_set_recipe_v1(
            key.as_ptr(),
            key.len(),
            generation,
            recipe.as_ptr(),
            recipe.len(),
        )
    };
    assert_eq!(status, OK, "set_recipe {key}");
}

fn drop_master(key: &str, generation: u64) {
    // SAFETY: live local key slice.
    let status = unsafe { narwhal_master_store_drop_v1(key.as_ptr(), key.len(), generation) };
    assert_eq!(status, OK, "drop_master {key}");
}

fn c_acquire(key: &[u8], expected_generation: u64) -> (i32, u64) {
    let req = MasterReadLeaseAcquireRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<MasterReadLeaseAcquireRequestV1>() as u32,
        expected_generation,
        key: key.as_ptr(),
        key_len: key.len() as u64,
    };
    let mut token = SENTINEL_TOKEN;
    // SAFETY: aligned live locals with non-aliasing token output.
    let status = unsafe { narwhal_master_read_leases_acquire_v1(&req, &mut token) };
    (status, token)
}

fn c_info(token: u64) -> (i32, MasterReadLeaseInfoV1) {
    let mut info = MasterReadLeaseInfoV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<MasterReadLeaseInfoV1>() as u32,
        generation: 99,
        data_len: 99,
        wrapper_len: 99,
        recipe_len: 99,
        sha256: [0x5A; 32],
        has_recipe: 99,
        reserved: 99,
    };
    // SAFETY: aligned live output struct.
    let status = unsafe { narwhal_master_read_leases_info_v1(token, &mut info) };
    (status, info)
}

fn c_stats() -> MasterReadLeaseStatsV1 {
    let mut stats = MasterReadLeaseStatsV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<MasterReadLeaseStatsV1>() as u32,
        open_leases: 99,
        pinned_bytes: 99,
        max_open_leases: 99,
        max_pinned_bytes: 99,
        closing: 99,
        reserved: 99,
    };
    // SAFETY: aligned live output struct.
    assert_eq!(
        unsafe { narwhal_master_read_leases_stats_v1(&mut stats) },
        OK
    );
    stats
}

fn c_read_range(token: u64, part: u32, offset: u64, byte_len: u64, out: &mut [u8]) -> i64 {
    let req = MasterReadLeaseRangeRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<MasterReadLeaseRangeRequestV1>() as u32,
        token,
        part,
        reserved: 0,
        offset,
        byte_len,
    };
    // SAFETY: aligned request and writable `out` slice.
    unsafe { narwhal_master_read_leases_read_range_v1(&req, out.as_mut_ptr(), out.len()) }
}

#[test]
fn literal_exact_byte_range_reads_and_survival_after_drop_rebind_and_set_recipe() {
    let mut scope = LeaseTestScope::enter();
    assert_eq!(narwhal_master_read_leases_abi(), 1);

    let (gen1, _sha1) = put_master("m-lease-1", &LITERAL_BYTES);
    set_recipe("m-lease-1", gen1, LITERAL_RECIPE_1);

    let expected_digest: [u8; 32] = Sha256::digest(LITERAL_BYTES).into();
    let (status, token) = c_acquire(b"m-lease-1", gen1);
    assert_eq!(status, OK);
    assert_ne!(token, 0);
    assert_ne!(token, SENTINEL_TOKEN);
    scope.track(token);

    let (info_status, info) = c_info(token);
    assert_eq!(info_status, OK);
    assert_eq!(info.generation, gen1);
    assert_eq!(info.data_len, 4);
    assert_eq!(info.wrapper_len, LITERAL_WRAPPER.len() as u64);
    assert_eq!(info.recipe_len, LITERAL_RECIPE_1.len() as u64);
    assert_eq!(info.sha256, expected_digest);
    assert_eq!(info.has_recipe, 1);
    assert_eq!(info.reserved, 0);

    // Query required length with NULL / 0 capacity.
    let query_req = MasterReadLeaseRangeRequestV1 {
        abi_version: ABI_VERSION,
        record_size: std::mem::size_of::<MasterReadLeaseRangeRequestV1>() as u32,
        token,
        part: PART_DATA,
        reserved: 0,
        offset: 1,
        byte_len: 2,
    };
    // SAFETY: null/0 length query is documented and leaves output untouched.
    assert_eq!(
        unsafe { narwhal_master_read_leases_read_range_v1(&query_req, null_mut(), 0) },
        2
    );

    // Insufficient capacity leaves caller bytes untouched.
    let mut too_small = [0xA5u8; 1];
    assert_eq!(c_read_range(token, PART_DATA, 1, 2, &mut too_small), 2);
    assert_eq!(too_small, [0xA5]);

    // Literal acceptance: offset 1 / count 2 returns [20, 30], leaving trailing sentinel bytes intact.
    let mut out = [0x5Au8; 4];
    assert_eq!(c_read_range(token, PART_DATA, 1, 2, &mut out), 2);
    assert_eq!(&out[..2], &[20, 30]);
    assert_eq!(&out[2..], &[0x5A, 0x5A]);

    // Wrapper and recipe range reads.
    let mut wrapper_tail = [0u8; 5];
    assert_eq!(
        c_read_range(token, PART_WRAPPER, 7, 5, &mut wrapper_tail),
        5
    );
    assert_eq!(&wrapper_tail, b"Shape");

    let mut recipe_slice = [0u8; 7];
    assert_eq!(c_read_range(token, PART_RECIPE, 2, 7, &mut recipe_slice), 7);
    assert_eq!(&recipe_slice, b"fixture");

    // Installing a replacement Entry via set_recipe leaves the leased entry's frozen recipe intact.
    set_recipe("m-lease-1", gen1, LITERAL_RECIPE_2);
    let (info_status2, info2) = c_info(token);
    assert_eq!(info_status2, OK);
    assert_eq!(info2.recipe_len, LITERAL_RECIPE_1.len() as u64);
    let mut frozen_recipe = vec![0u8; LITERAL_RECIPE_1.len()];
    assert_eq!(
        c_read_range(
            token,
            PART_RECIPE,
            0,
            LITERAL_RECIPE_1.len() as u64,
            &mut frozen_recipe
        ),
        LITERAL_RECIPE_1.len() as i64
    );
    assert_eq!(frozen_recipe, LITERAL_RECIPE_1);

    // Delete unbound source key: existing lease still reads, new acquire refuses ABSENT.
    drop_master("m-lease-1", gen1);
    let (absent_status, absent_token) = c_acquire(b"m-lease-1", gen1);
    assert_eq!((absent_status, absent_token), (ABSENT, SENTINEL_TOKEN));

    let mut after_drop = [0u8; 2];
    assert_eq!(c_read_range(token, PART_DATA, 1, 2, &mut after_drop), 2);
    assert_eq!(after_drop, [20, 30]);

    // Re-putting the same key name installs a higher generation; old lease still reads old bytes.
    let (gen2, _) = put_master("m-lease-1", &[99, 88, 77]);
    assert_ne!(gen2, gen1);
    assert_eq!(
        c_acquire(b"m-lease-1", gen1),
        (GENERATION_MISMATCH, SENTINEL_TOKEN)
    );
    assert_eq!(c_read_range(token, PART_DATA, 1, 2, &mut after_drop), 2);
    assert_eq!(after_drop, [20, 30]);

    let (status2, token2) = c_acquire(b"m-lease-1", gen2);
    assert_eq!(status2, OK);
    scope.track(token2);
    let mut new_bytes = [0u8; 3];
    assert_eq!(c_read_range(token2, PART_DATA, 0, 3, &mut new_bytes), 3);
    assert_eq!(new_bytes, [99, 88, 77]);

    // Release and double release.
    assert_eq!(narwhal_master_read_leases_release_v1(token), OK);
    scope.untrack(token);
    assert_eq!(narwhal_master_read_leases_release_v1(token), ABSENT);
    assert_eq!(
        c_read_range(token, PART_DATA, 0, 1, &mut new_bytes),
        -(ABSENT as i64)
    );
    let (dead_info_status, dead_info) = c_info(token);
    assert_eq!(dead_info_status, ABSENT);
    assert_eq!(dead_info.generation, 99);

    assert_eq!(narwhal_master_read_leases_release_v1(token2), OK);
    scope.untrack(token2);
    let stats = c_stats();
    assert_eq!(stats.open_leases, 0);
    assert_eq!(stats.pinned_bytes, 0);

    scope.reset();
}

#[repr(align(8))]
struct Aligned64([u8; 64]);

#[test]
fn wrong_zero_generation_and_malformed_abi_refuse_before_writes() {
    let mut scope = LeaseTestScope::enter();

    let (gen1, _) = put_master("m-malformed", &LITERAL_BYTES);
    let baseline = c_stats();

    // Zero generation, wrong generation, absent key, invalid keys.
    assert_eq!(c_acquire(b"m-malformed", 0), (INVALID, SENTINEL_TOKEN));
    assert_eq!(
        c_acquire(b"m-malformed", gen1 + 1),
        (GENERATION_MISMATCH, SENTINEL_TOKEN)
    );
    assert_eq!(c_acquire(b"m-absent", gen1), (ABSENT, SENTINEL_TOKEN));
    assert_eq!(c_acquire(b"", gen1), (INVALID, SENTINEL_TOKEN));
    assert_eq!(c_acquire(b"bad key", gen1), (INVALID, SENTINEL_TOKEN));
    let long_key = vec![b'k'; 257];
    assert_eq!(c_acquire(&long_key, gen1), (INVALID, SENTINEL_TOKEN));
    assert_eq!(c_stats(), baseline);

    // Null / bad ABI version / bad record_size / misaligned / aliased pointers.
    let req_size = std::mem::size_of::<MasterReadLeaseAcquireRequestV1>() as u32;
    let valid_req = MasterReadLeaseAcquireRequestV1 {
        abi_version: ABI_VERSION,
        record_size: req_size,
        expected_generation: gen1,
        key: b"m-malformed".as_ptr(),
        key_len: 11,
    };
    let mut token = SENTINEL_TOKEN;
    // SAFETY: documented refusal probes.
    unsafe {
        assert_eq!(
            narwhal_master_read_leases_acquire_v1(null(), &mut token),
            INVALID
        );
        assert_eq!(
            narwhal_master_read_leases_acquire_v1(&valid_req, null_mut()),
            INVALID
        );
        let bad_abi = MasterReadLeaseAcquireRequestV1 {
            abi_version: 2,
            ..valid_req
        };
        assert_eq!(
            narwhal_master_read_leases_acquire_v1(&bad_abi, &mut token),
            INVALID
        );
        let bad_size = MasterReadLeaseAcquireRequestV1 {
            record_size: req_size - 1,
            ..valid_req
        };
        assert_eq!(
            narwhal_master_read_leases_acquire_v1(&bad_size, &mut token),
            INVALID
        );
        let wrap_key = MasterReadLeaseAcquireRequestV1 {
            key: usize::MAX as *const u8,
            key_len: 4,
            ..valid_req
        };
        assert_eq!(
            narwhal_master_read_leases_acquire_v1(&wrap_key, &mut token),
            INVALID
        );
    }
    assert_eq!(token, SENTINEL_TOKEN);

    // Misaligned acquire request and misaligned token output.
    let mut buf = Aligned64([0u8; 64]);
    // SAFETY: `buf` has 64 bytes; writing at offset 1 leaves room for 32 bytes.
    unsafe {
        std::ptr::write_unaligned(
            buf.0
                .as_mut_ptr()
                .add(1)
                .cast::<MasterReadLeaseAcquireRequestV1>(),
            MasterReadLeaseAcquireRequestV1 {
                abi_version: ABI_VERSION,
                record_size: req_size,
                expected_generation: gen1,
                key: b"m-malformed".as_ptr(),
                key_len: 11,
            },
        );
        assert_eq!(
            narwhal_master_read_leases_acquire_v1(
                buf.0
                    .as_ptr()
                    .add(1)
                    .cast::<MasterReadLeaseAcquireRequestV1>(),
                &mut token,
            ),
            INVALID
        );
        std::ptr::copy_nonoverlapping(
            SENTINEL_TOKEN.to_le_bytes().as_ptr(),
            buf.0.as_mut_ptr().add(1),
            8,
        );
        assert_eq!(
            narwhal_master_read_leases_acquire_v1(
                &valid_req,
                buf.0.as_mut_ptr().add(1).cast::<u64>(),
            ),
            INVALID
        );
        assert_eq!(
            std::ptr::read_unaligned(buf.0.as_ptr().add(1).cast::<u64>()),
            SENTINEL_TOKEN
        );
    }

    // Token aliasing request struct or key slice.
    let mut aliased_req = MasterReadLeaseAcquireRequestV1 {
        abi_version: ABI_VERSION,
        record_size: req_size,
        expected_generation: gen1,
        key: b"m-malformed".as_ptr(),
        key_len: 11,
    };
    let aliased_tok_ptr = (&mut aliased_req as *mut MasterReadLeaseAcquireRequestV1).cast::<u64>();
    // SAFETY: aligned aliasing probe.
    assert_eq!(
        unsafe { narwhal_master_read_leases_acquire_v1(&aliased_req, aliased_tok_ptr) },
        INVALID
    );
    assert_eq!(aliased_req.abi_version, ABI_VERSION);

    let mut key_u64 = [0u64; 2];
    let key_bytes = b"m-malformed";
    // SAFETY: 11 bytes fit in 16 bytes of `key_u64`.
    unsafe {
        std::ptr::copy_nonoverlapping(
            key_bytes.as_ptr(),
            key_u64.as_mut_ptr().cast::<u8>(),
            key_bytes.len(),
        );
    }
    let aliased_key_req = MasterReadLeaseAcquireRequestV1 {
        abi_version: ABI_VERSION,
        record_size: req_size,
        expected_generation: gen1,
        key: key_u64.as_ptr().cast::<u8>(),
        key_len: key_bytes.len() as u64,
    };
    // SAFETY: aligned aliasing probe.
    assert_eq!(
        unsafe { narwhal_master_read_leases_acquire_v1(&aliased_key_req, key_u64.as_mut_ptr()) },
        INVALID
    );
    assert_eq!(c_stats(), baseline);

    // Acquire a valid lease to probe read_range, info, and stats error boundaries.
    let (ok_status, live_tok) = c_acquire(b"m-malformed", gen1);
    assert_eq!(ok_status, OK);
    scope.track(live_tok);

    // Missing recipe on PART_RECIPE -> -(ABSENT as i64).
    let mut out = [0xCCu8; 8];
    assert_eq!(
        c_read_range(live_tok, PART_RECIPE, 0, 1, &mut out),
        -(ABSENT as i64)
    );
    assert_eq!(out, [0xCC; 8]);

    // Overflow, out-of-bounds offset/len, bad part, bad reserved, null output with nonzero cap.
    assert_eq!(
        c_read_range(live_tok, PART_DATA, u64::MAX - 1, 4, &mut out),
        -(INVALID as i64)
    );
    assert_eq!(
        c_read_range(live_tok, PART_DATA, 5, 0, &mut out),
        -(INVALID as i64)
    );
    assert_eq!(
        c_read_range(live_tok, PART_DATA, 2, 3, &mut out),
        -(INVALID as i64)
    );
    assert_eq!(c_read_range(live_tok, 9, 0, 1, &mut out), -(INVALID as i64));
    // Zero-length read at exact end offset succeeds and writes nothing.
    assert_eq!(c_read_range(live_tok, PART_DATA, 4, 0, &mut out), 0);
    assert_eq!(out, [0xCC; 8]);

    let range_req_size = std::mem::size_of::<MasterReadLeaseRangeRequestV1>() as u32;
    let bad_reserved = MasterReadLeaseRangeRequestV1 {
        abi_version: ABI_VERSION,
        record_size: range_req_size,
        token: live_tok,
        part: PART_DATA,
        reserved: 1,
        offset: 0,
        byte_len: 1,
    };
    // SAFETY: documented invalid descriptor probes.
    unsafe {
        assert_eq!(
            narwhal_master_read_leases_read_range_v1(&bad_reserved, out.as_mut_ptr(), out.len()),
            -(INVALID as i64)
        );
        let ok_range = MasterReadLeaseRangeRequestV1 {
            reserved: 0,
            ..bad_reserved
        };
        assert_eq!(
            narwhal_master_read_leases_read_range_v1(&ok_range, null_mut(), 4),
            -(INVALID as i64)
        );
        let mut aliased_range = ok_range;
        let alias_out = (&mut aliased_range as *mut MasterReadLeaseRangeRequestV1).cast::<u8>();
        assert_eq!(
            narwhal_master_read_leases_read_range_v1(&aliased_range, alias_out, 8),
            -(INVALID as i64)
        );
        assert_eq!(aliased_range.abi_version, ABI_VERSION);
    }

    // Bad info/stats headers leave caller structs untouched.
    let mut bad_info = MasterReadLeaseInfoV1 {
        abi_version: 2,
        record_size: std::mem::size_of::<MasterReadLeaseInfoV1>() as u32,
        generation: 777,
        data_len: 777,
        wrapper_len: 777,
        recipe_len: 777,
        sha256: [0x11; 32],
        has_recipe: 777,
        reserved: 777,
    };
    // SAFETY: documented invalid ABI version probe.
    assert_eq!(
        unsafe { narwhal_master_read_leases_info_v1(live_tok, &mut bad_info) },
        INVALID
    );
    assert_eq!(bad_info.generation, 777);

    let mut bad_stats = MasterReadLeaseStatsV1 {
        abi_version: ABI_VERSION,
        record_size: 4,
        open_leases: 888,
        pinned_bytes: 888,
        max_open_leases: 888,
        max_pinned_bytes: 888,
        closing: 888,
        reserved: 888,
    };
    // SAFETY: documented invalid record_size probe.
    assert_eq!(
        unsafe { narwhal_master_read_leases_stats_v1(&mut bad_stats) },
        INVALID
    );
    assert_eq!(bad_stats.open_leases, 888);

    assert_eq!(narwhal_master_read_leases_release_v1(live_tok), OK);
    scope.untrack(live_tok);
    assert_eq!(narwhal_master_read_leases_release_v1(0), ABSENT);
    scope.reset();
}

#[test]
fn c_abi_enforces_pinned_byte_and_open_lease_limits_and_reclaims_on_release() {
    let mut scope = LeaseTestScope::enter();

    // Test pinned-byte budget (512 MiB) using one shared 16 MiB entry: 32 * 16 MiB == 512 MiB.
    let chunk_16m = vec![0x42u8; 16 * 1024 * 1024];
    let (gen_big, _) = put_master("m-big", &chunk_16m);
    let mut big_tokens = Vec::with_capacity(32);
    for _ in 0..32 {
        let (st, tok) = c_acquire(b"m-big", gen_big);
        assert_eq!(st, OK);
        scope.track(tok);
        big_tokens.push(tok);
    }
    let stats_full = c_stats();
    assert_eq!(stats_full.open_leases, 32);
    assert_eq!(stats_full.pinned_bytes, DEFAULT_MAX_PINNED_BYTES);

    // 33rd lease (even for a 4-byte entry) exceeds 512 MiB budget and must refuse LIMIT.
    let (gen_small, _) = put_master("m-small", &LITERAL_BYTES);
    assert_eq!(c_acquire(b"m-small", gen_small), (LIMIT, SENTINEL_TOKEN));
    assert_eq!(c_stats().open_leases, 32);
    assert_eq!(c_stats().pinned_bytes, DEFAULT_MAX_PINNED_BYTES);

    // Releasing one 16 MiB lease frees 16 MiB of budget so small and 16 MiB leases succeed again.
    let popped = big_tokens.pop().unwrap();
    assert_eq!(narwhal_master_read_leases_release_v1(popped), OK);
    scope.untrack(popped);
    let (st_small, tok_small) = c_acquire(b"m-small", gen_small);
    assert_eq!(st_small, OK);
    scope.track(tok_small);
    assert_eq!(narwhal_master_read_leases_release_v1(tok_small), OK);
    scope.untrack(tok_small);
    for tok in big_tokens {
        assert_eq!(narwhal_master_read_leases_release_v1(tok), OK);
        scope.untrack(tok);
    }
    assert_eq!(c_stats().open_leases, 0);
    assert_eq!(c_stats().pinned_bytes, 0);

    // Test open-lease limit (4096) with 4-byte entries.
    let mut small_tokens = Vec::with_capacity(DEFAULT_MAX_OPEN_LEASES);
    for _ in 0..DEFAULT_MAX_OPEN_LEASES {
        let (st, tok) = c_acquire(b"m-small", gen_small);
        assert_eq!(st, OK);
        scope.track(tok);
        small_tokens.push(tok);
    }
    assert_eq!(c_stats().open_leases, DEFAULT_MAX_OPEN_LEASES as u64);
    assert_eq!(c_acquire(b"m-small", gen_small), (LIMIT, SENTINEL_TOKEN));

    let popped_small = small_tokens.pop().unwrap();
    assert_eq!(narwhal_master_read_leases_release_v1(popped_small), OK);
    scope.untrack(popped_small);
    let (st_reclaimed, tok_reclaimed) = c_acquire(b"m-small", gen_small);
    assert_eq!(st_reclaimed, OK);
    scope.track(tok_reclaimed);
    assert_eq!(narwhal_master_read_leases_release_v1(tok_reclaimed), OK);
    scope.untrack(tok_reclaimed);
    for tok in small_tokens {
        assert_eq!(narwhal_master_read_leases_release_v1(tok), OK);
        scope.untrack(tok);
    }
    assert_eq!(c_stats().open_leases, 0);
    assert_eq!(c_stats().pinned_bytes, 0);

    scope.reset();
}

#[test]
fn c_abi_close_rejects_new_acquires_returns_busy_while_open_and_drains_cleanly() {
    let mut scope = LeaseTestScope::enter();

    let (gen1, _) = put_master("m-drain", &LITERAL_BYTES);
    let (s1, t1) = c_acquire(b"m-drain", gen1);
    assert_eq!(s1, OK);
    scope.track(t1);
    let (s2, t2) = c_acquire(b"m-drain", gen1);
    assert_eq!(s2, OK);
    scope.track(t2);

    // Close while leases remain open -> BUSY, closing=1, open leases preserved.
    assert_eq!(narwhal_master_read_leases_close_v1(), BUSY);
    assert_eq!(narwhal_master_read_leases_reopen_v1(), BUSY);
    let stats = c_stats();
    assert_eq!(stats.closing, 1);
    assert_eq!(stats.open_leases, 2);

    // New acquisitions fail with CLOSED without disturbing existing leases.
    assert_eq!(c_acquire(b"m-drain", gen1), (CLOSED, SENTINEL_TOKEN));

    let mut out = [0u8; 2];
    assert_eq!(c_read_range(t1, PART_DATA, 1, 2, &mut out), 2);
    assert_eq!(out, [20, 30]);
    assert_eq!(c_read_range(t2, PART_DATA, 2, 2, &mut out), 2);
    assert_eq!(out, [30, 40]);

    // Release one -> close still returns BUSY.
    assert_eq!(narwhal_master_read_leases_release_v1(t1), OK);
    scope.untrack(t1);
    assert_eq!(narwhal_master_read_leases_close_v1(), BUSY);
    assert_eq!(c_acquire(b"m-drain", gen1), (CLOSED, SENTINEL_TOKEN));

    // Release final lease -> close drains cleanly and returns OK.
    assert_eq!(narwhal_master_read_leases_release_v1(t2), OK);
    scope.untrack(t2);
    assert_eq!(narwhal_master_read_leases_close_v1(), OK);
    let drained = c_stats();
    assert_eq!(drained.open_leases, 0);
    assert_eq!(drained.pinned_bytes, 0);
    assert_eq!(drained.closing, 1);

    // Still closed until explicit reopen; old tokens never alias new tokens.
    assert_eq!(c_acquire(b"m-drain", gen1), (CLOSED, SENTINEL_TOKEN));
    assert_eq!(narwhal_master_read_leases_reopen_v1(), OK);

    let (s3, t3) = c_acquire(b"m-drain", gen1);
    assert_eq!(s3, OK);
    scope.track(t3);
    assert_ne!(t3, t1);
    assert_ne!(t3, t2);
    assert_eq!(
        c_read_range(t1, PART_DATA, 0, 1, &mut out),
        -(ABSENT as i64)
    );
    assert_eq!(
        c_read_range(t2, PART_DATA, 0, 1, &mut out),
        -(ABSENT as i64)
    );
    assert_eq!(c_read_range(t3, PART_DATA, 0, 2, &mut out), 2);
    assert_eq!(out, [10, 20]);

    assert_eq!(narwhal_master_read_leases_release_v1(t3), OK);
    scope.untrack(t3);
    scope.reset();
}

#[test]
fn safe_rust_api_round_trip_bounds_and_concurrent_reads() {
    let mut scope = LeaseTestScope::enter();

    assert!(ReadLeaseRegistry::with_limits(0, 10).is_err());
    assert!(ReadLeaseRegistry::with_limits(1, 0).is_err());

    let (gen1, _) = put_master("m-rust", &LITERAL_BYTES);
    set_recipe("m-rust", gen1, LITERAL_RECIPE_1);

    // Isolated ReadLeaseRegistry with tight bounds (4 data + 13 recipe = 17 bytes <= 20).
    let mut local = ReadLeaseRegistry::with_limits(2, 20).expect("valid limits");
    let mut other = ReadLeaseRegistry::with_limits(2, 20).expect("other limits");
    assert_eq!(local.acquire(b"m-rust", 0), Err(INVALID));
    assert_eq!(local.acquire(b"m-rust", gen1 + 1), Err(GENERATION_MISMATCH));
    let lt1 = local.acquire(b"m-rust", gen1).expect("17 <= 20");
    assert_eq!(local.acquire(b"m-rust", gen1), Err(LIMIT)); // 17 + 17 > 20
    assert_eq!(other.read_range(lt1, PART_DATA, 0, 1), Err(ABSENT));
    assert_eq!(other.release(lt1), Err(ABSENT));
    assert_eq!(
        master_read_leases::read_range(lt1, PART_DATA, 0, 1),
        Err(ABSENT)
    );
    assert_eq!(local.read_range(lt1, PART_DATA, 1, 2), Ok(vec![20, 30]));
    let linfo = local.info(lt1).expect("info");
    assert_eq!(linfo.generation, gen1);
    assert_eq!(linfo.data_len, 4);
    assert_eq!(linfo.recipe_len, LITERAL_RECIPE_1.len() as u64);
    assert!(linfo.has_recipe);
    assert_eq!(local.close(), BUSY);
    assert_eq!(local.acquire(b"m-rust", gen1), Err(CLOSED));
    assert_eq!(local.release(lt1), Ok(()));
    assert_eq!(local.close(), OK);
    assert_eq!(local.stats().pinned_bytes, 0);

    // Process-wide safe Rust API + concurrent readers surviving source drop.
    let tok = master_read_leases::acquire(b"m-rust", gen1).expect("process acquire");
    scope.track(tok);
    let expected_sha: [u8; 32] = Sha256::digest(LITERAL_BYTES).into();
    let meta = master_read_leases::info(tok).expect("process info");
    assert_eq!(meta.sha256, expected_sha);
    assert_eq!(meta.generation, gen1);

    drop_master("m-rust", gen1);

    let mut handles = Vec::new();
    for _ in 0..4 {
        handles.push(std::thread::spawn(move || {
            for _ in 0..32 {
                assert_eq!(
                    master_read_leases::read_range(tok, PART_DATA, 1, 2),
                    Ok(vec![20, 30])
                );
                assert_eq!(
                    master_read_leases::read_range(
                        tok,
                        PART_RECIPE,
                        0,
                        LITERAL_RECIPE_1.len() as u64
                    ),
                    Ok(LITERAL_RECIPE_1.to_vec())
                );
            }
        }));
    }
    for h in handles {
        h.join().expect("reader thread");
    }

    assert_eq!(master_read_leases::release(tok), Ok(()));
    scope.untrack(tok);
    assert_eq!(master_read_leases::release(tok), Err(ABSENT));
    let stats = master_read_leases::stats().expect("stats");
    assert_eq!(stats.open_leases, 0);
    assert_eq!(stats.pinned_bytes, 0);

    scope.reset();
}
