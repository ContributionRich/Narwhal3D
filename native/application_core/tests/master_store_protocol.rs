//! C ABI contract of the exact master/recipe store (one process-wide table).
use narwhal_application_core::master_store::*;
use std::ptr::{null, null_mut};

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
fn abi_round_trip_snapshot_and_restore() {
    assert_eq!(narwhal_master_store_abi(), 1);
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
    assert_eq!(unsafe { narwhal_master_store_snapshot_v1(&mut handle) }, OK);
    // SAFETY: live locals.
    assert_eq!(
        unsafe { narwhal_master_store_drop_v1(b"m-protocol-1".as_ptr(), 12, generation) },
        OK
    );
    assert_eq!(read("m-protocol-1", 0, 0), Err(-(ABSENT as i64)));
    let mut restored = 0u64;
    let keys = b"m-protocol-1";
    // SAFETY: live locals.
    assert_eq!(
        unsafe {
            narwhal_master_store_restore_v1(handle, keys.as_ptr(), keys.len(), &mut restored)
        },
        OK
    );
    assert_eq!(restored, 1);
    assert_eq!(
        read("m-protocol-1", 0, generation).unwrap(),
        b"\x00exact\xffbytes"
    );
    assert_eq!(read("m-protocol-1", 2, 0).unwrap(), recipe);
    // SAFETY: null/0 restores every captured key; nonzero length with null is invalid.
    assert_eq!(
        unsafe { narwhal_master_store_restore_v1(handle, null(), 3, &mut restored) },
        INVALID
    );
    assert_eq!(narwhal_master_store_release_v1(handle), OK);
    assert_eq!(narwhal_master_store_release_v1(handle), ABSENT);
    let (mut e, mut s, mut b) = (0u64, 0u64, 0u64);
    // SAFETY: live locals.
    assert_eq!(
        unsafe { narwhal_master_store_stats_v1(&mut e, &mut s, &mut b) },
        OK
    );
    assert!(e >= 1 && b >= 12);
    assert_eq!(narwhal_master_store_clear_v1(), OK);
    assert_eq!(read("m-protocol-1", 0, 0), Err(-(ABSENT as i64)));
}
