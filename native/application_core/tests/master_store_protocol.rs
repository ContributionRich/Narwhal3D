//! C ABI contract of the exact master/recipe store (one process-wide table).
use narwhal_application_core::master_store::*;
use std::ptr::{null, null_mut};
use std::sync::Mutex;

/// One process-wide store: tests that clear it or count in it run one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn put(key: &str, data: &[u8]) -> (i32, u64, [u8; 32]) {
    let (mut generation, mut sha) = (0u64, [0u8; 32]);
    // SAFETY: every buffer is a live local of the stated length.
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
    (status, generation, sha)
}

fn read(key: &str, part: u32, generation: u64) -> Result<Vec<u8>, i64> {
    // SAFETY: a null zero-capacity output only measures.
    let need = unsafe {
        narwhal_master_store_read_v1(key.as_ptr(), key.len(), part, generation, null_mut(), 0)
    };
    if need < 0 {
        return Err(need);
    }
    let mut out = vec![0u8; need as usize];
    // SAFETY: output addresses `need` writable bytes.
    let got = unsafe {
        narwhal_master_store_read_v1(
            key.as_ptr(),
            key.len(),
            part,
            generation,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(got, need);
    Ok(out)
}

#[test]
fn abi_round_trip_rollback_scope_restore() {
    let _serial = serial();
    assert_eq!(narwhal_master_store_abi(), 2);
    let (status, generation, sha) = put("m-protocol-1", b"\x00exact\xffbytes");
    assert_eq!(status, OK);
    assert_ne!(sha, [0; 32]);
    assert_eq!(put("m-protocol-1", b"x").0, EXISTS);
    assert_eq!(
        read("m-protocol-1", 0, generation).unwrap(),
        b"\x00exact\xffbytes"
    );
    assert_eq!(
        read("m-protocol-1", 0, generation + 7),
        Err(-(GENERATION_MISMATCH as i64))
    );
    let recipe = br#"{"kind":"boolean","operands":[{"kind":"box"},{"kind":"cylinder"}]}"#;
    // SAFETY: live locals.
    assert_eq!(
        unsafe {
            narwhal_master_store_set_recipe_v1(
                b"m-protocol-1".as_ptr(),
                12,
                generation,
                recipe.as_ptr(),
                recipe.len(),
            )
        },
        OK
    );
    let (mut g, mut n, mut digest, mut has) = (0u64, 0u64, [0u8; 32], 0u8);
    // SAFETY: live locals.
    assert_eq!(
        unsafe {
            narwhal_master_store_info_v1(
                b"m-protocol-1".as_ptr(),
                12,
                &mut g,
                &mut n,
                digest.as_mut_ptr(),
                &mut has,
            )
        },
        OK
    );
    assert_eq!((g, n, digest, has), (generation, 12, sha, 1));

    let mut handle = 0u64;
    // SAFETY: live local.
    assert_eq!(unsafe { narwhal_master_rollback_take_v1(&mut handle) }, OK);
    // SAFETY: live locals.
    assert_eq!(
        unsafe { narwhal_master_store_drop_v1(b"m-protocol-1".as_ptr(), 12, generation) },
        OK
    );
    assert_eq!(read("m-protocol-1", 0, 0), Err(-(ABSENT as i64)));
    let (mut restored, mut changed) = (0u64, 0u64);
    let keys = b"m-protocol-1";
    // SAFETY: live locals.
    assert_eq!(
        unsafe {
            narwhal_master_rollback_restore_v1(
                handle,
                0,
                keys.as_ptr(),
                keys.len(),
                null(),
                0,
                &mut restored,
                &mut changed,
            )
        },
        OK
    );
    assert_eq!(restored, 1);
    assert_eq!(
        read("m-protocol-1", 0, generation).unwrap(),
        b"\x00exact\xffbytes"
    );
    assert_eq!(read("m-protocol-1", 2, 0).unwrap(), recipe);
    // SAFETY: a nonzero length with a null list is invalid.
    assert_eq!(
        unsafe {
            narwhal_master_rollback_restore_v1(
                handle,
                0,
                null(),
                3,
                null(),
                0,
                &mut restored,
                &mut changed,
            )
        },
        INVALID
    );
    // SAFETY: `freed` may be null.
    assert_eq!(
        unsafe { narwhal_master_rollback_release_v1(handle, null_mut()) },
        OK
    );
    assert_eq!(
        unsafe { narwhal_master_rollback_release_v1(handle, null_mut()) },
        ABSENT
    );
    let (mut e, mut s, mut b) = (0u64, 0u64, 0u64);
    // SAFETY: live locals.
    assert_eq!(
        unsafe { narwhal_master_store_stats_v1(&mut e, &mut s, &mut b) },
        OK
    );
    assert!(e >= 1 && b >= 12);
    object_identity_round_trip();
    assert_eq!(narwhal_master_store_clear_v1(), OK);
    assert_eq!(read("m-protocol-1", 0, 0), Err(-(ABSENT as i64)));
    let mut bound = 9u64;
    // SAFETY: live local.
    assert_eq!(
        unsafe { narwhal_master_store_object_stats_v1(&mut bound) },
        OK
    );
    assert_eq!(bound, 0, "clear resets object bindings");
}

fn object_of(object: &[u8; 16]) -> (i64, u64, Vec<u8>) {
    let (mut generation, mut key) = (7u64, vec![0u8; 64]);
    // SAFETY: live locals of the stated sizes.
    let n = unsafe {
        narwhal_master_store_object_v1(object.as_ptr(), &mut generation, key.as_mut_ptr(), 64)
    };
    key.truncate(n.max(0) as usize);
    (n, generation, key)
}

/// ABI2: document object identity -> exact master handle, under the same Undo capture.
fn object_identity_round_trip() {
    let (a, b) = ([0x5a; 16], [0x6b; 16]);
    let (status, generation, _) = put("m-protocol-object", b"exact-object");
    assert_eq!(status, OK);
    let key = b"m-protocol-object";
    // SAFETY: live locals; a null object pointer is refused.
    unsafe {
        assert_eq!(
            narwhal_master_store_bind_object_v1(null(), key.as_ptr(), key.len(), generation),
            INVALID
        );
        assert_eq!(
            narwhal_master_store_bind_object_v1(
                a.as_ptr(),
                key.as_ptr(),
                key.len(),
                generation + 1
            ),
            GENERATION_MISMATCH
        );
        assert_eq!(
            narwhal_master_store_bind_object_v1(a.as_ptr(), key.as_ptr(), key.len(), generation),
            OK
        );
        assert_eq!(
            narwhal_master_store_copy_object_v1(a.as_ptr(), b.as_ptr()),
            OK
        );
        assert_eq!(
            narwhal_master_store_drop_v1(key.as_ptr(), key.len(), 0),
            BOUND
        );
    }
    assert_eq!(object_of(&a), (key.len() as i64, generation, key.to_vec()));
    assert_eq!(object_of(&b).1, generation);
    let mut handle = 0u64;
    // SAFETY: live locals.
    assert_eq!(unsafe { narwhal_master_rollback_take_v1(&mut handle) }, OK);
    // SAFETY: live locals.
    unsafe {
        assert_eq!(narwhal_master_store_unbind_object_v1(a.as_ptr()), OK);
        assert_eq!(narwhal_master_store_unbind_object_v1(b.as_ptr()), OK);
        assert_eq!(narwhal_master_store_drop_v1(key.as_ptr(), key.len(), 0), OK);
    }
    assert_eq!(object_of(&a), (-(ABSENT as i64), 0, vec![]));
    let mut both = a.to_vec();
    both.extend_from_slice(&b);
    let (mut restored, mut changed) = (0u64, 0u64);
    // SAFETY: `both` holds two 16-byte ids; outputs are live locals.
    assert_eq!(
        unsafe {
            narwhal_master_rollback_restore_v1(
                handle,
                0,
                null(),
                0,
                both.as_ptr(),
                2,
                &mut restored,
                &mut changed,
            )
        },
        OK
    );
    assert_eq!(changed, 2);
    assert_eq!(object_of(&b).1, generation);
    assert_eq!(
        read("m-protocol-object", 0, generation).unwrap(),
        b"exact-object"
    );
    // SAFETY: a null list with a nonzero count is refused.
    assert_eq!(
        unsafe {
            narwhal_master_rollback_restore_v1(
                handle,
                0,
                null(),
                0,
                null(),
                1,
                &mut restored,
                &mut changed,
            )
        },
        INVALID
    );
    let mut equal = 9u8;
    // SAFETY: live local; a null output is refused.
    unsafe {
        assert_eq!(
            narwhal_master_store_snapshot_equal_v1(handle, handle, &mut equal),
            OK
        );
        assert_eq!(equal, 1);
        assert_eq!(
            narwhal_master_store_snapshot_equal_v1(handle, u64::MAX, &mut equal),
            ABSENT
        );
        assert_eq!(
            narwhal_master_store_snapshot_equal_v1(handle, handle, std::ptr::null_mut()),
            INVALID
        );
    }
    // SAFETY: `freed` may be null.
    assert_eq!(
        unsafe { narwhal_master_rollback_release_v1(handle, null_mut()) },
        OK
    );
}

#[test]
fn rollback_token_abi_take_restore_release() {
    let _serial = serial();
    let (status, generation, _) = put("m-rollback-abi", b"\x01rollback\x00exact");
    assert_eq!(status, OK);
    let object = [0x5A; 16];
    let key = b"m-rollback-abi";
    assert_eq!(
        unsafe {
            narwhal_master_store_bind_object_v1(
                object.as_ptr(),
                key.as_ptr(),
                key.len(),
                generation,
            )
        },
        OK
    );
    let mut token = 0u64;
    assert_eq!(unsafe { narwhal_master_rollback_take_v1(&mut token) }, OK);
    assert_eq!(
        unsafe { narwhal_master_store_unbind_object_v1(object.as_ptr()) },
        OK
    );
    assert_eq!(
        unsafe { narwhal_master_store_drop_v1(key.as_ptr(), key.len(), generation) },
        OK
    );
    let (mut restored, mut changed) = (0u64, 0u64);
    let status = unsafe {
        narwhal_master_rollback_restore_v1(
            token,
            0,
            key.as_ptr(),
            key.len(),
            object.as_ptr(),
            1,
            &mut restored,
            &mut changed,
        )
    };
    assert_eq!((status, restored, changed), (OK, 1, 1));
    assert_eq!(
        read("m-rollback-abi", 0, generation).unwrap(),
        b"\x01rollback\x00exact"
    );
    let null = std::ptr::null();
    // whole == 2 (A1 slice 3b): every live binding back to the scope, natively.
    let live = unsafe {
        narwhal_master_rollback_restore_v1(token, 2, null, 0, null, 0, &mut restored, &mut changed)
    };
    assert_eq!((live, restored), (OK, 0));
    let listed = unsafe {
        narwhal_master_rollback_restore_v1(
            token,
            2,
            null,
            0,
            object.as_ptr(),
            1,
            &mut restored,
            &mut changed,
        )
    };
    assert_eq!(listed, INVALID, "whole == 2 takes no host object list");
    let refused = unsafe {
        narwhal_master_rollback_restore_v1(token, 3, null, 0, null, 0, &mut restored, &mut changed)
    };
    assert_eq!(refused, INVALID);
    let mut freed = 0u64;
    assert_eq!(
        unsafe { narwhal_master_rollback_release_v1(token, &mut freed) },
        OK
    );
    assert_eq!(freed, 1);
    let gone = unsafe {
        narwhal_master_rollback_restore_v1(token, 1, null, 0, null, 0, &mut restored, &mut changed)
    };
    assert_eq!(gone, ABSENT);
    let mut open = 9u64;
    assert_eq!(unsafe { narwhal_master_rollback_stats_v1(&mut open) }, OK);
    assert_eq!(open, 0);
    assert_eq!(
        unsafe { narwhal_master_store_unbind_object_v1(object.as_ptr()) },
        OK
    );
}
