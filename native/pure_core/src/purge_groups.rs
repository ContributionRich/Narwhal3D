//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure unused-group detection for `Purge Groups`, unused-linetype detection for
//! `Purge Linetypes` and unused-material detection for `Purge Materials`: each asks which
//! entries of an index-addressed table no object or layer refers to, so one engine serves
//! all three (negative built-in / "none" indices are ignored).
//!
//! Computes which group table indices (`0..group_count`) have zero active object
//! references, handling sparse, duplicate, and out-of-range membership indices
//! deterministically. Python owns `File3dm` table deletion, round-trip compaction,
//! and single-step Undo recording.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

const OK: i32 = 0;
const ERR_SHORT: i32 = 1;
const ERR_INVALID: i32 = -1;

/// OURS: Conservative table and membership admission caps to bound pure-core
/// allocations against malformed or hostile inputs.
pub const MAX_GROUPS: usize = 1_048_576;
pub const MAX_MEMBERSHIPS: usize = 16_777_216;

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

/// Compute unused group indices in `0..group_count` in ascending table order.
///
/// A group index is unused when zero entries in `memberships` reference it.
/// Duplicate membership indices are idempotent.
///
/// OURS: Negative or `>= group_count` membership indices (stale or sentinel values)
/// are ignored rather than failing the whole query so valid unreferenced groups
/// can still be purged deterministically.
pub fn unused_group_indices(group_count: usize, memberships: &[i64]) -> Option<Vec<u32>> {
    if group_count > MAX_GROUPS || memberships.len() > MAX_MEMBERSHIPS {
        return None;
    }
    if group_count == 0 {
        return Some(Vec::new());
    }
    let mut used = vec![false; group_count];
    for &raw in memberships {
        if let Ok(idx) = usize::try_from(raw) {
            if let Some(slot) = used.get_mut(idx) {
                *slot = true;
            }
        }
    }
    let mut unused = Vec::new();
    for (idx, &is_used) in used.iter().enumerate() {
        if !is_used {
            let narrowed = u32::try_from(idx).ok()?;
            unused.push(narrowed);
        }
    }
    Some(unused)
}

/// Compute unused group indices across a C ABI boundary into caller-owned buffers.
///
/// Returns:
/// - `0`: success; `*out_len` holds the exact unused count and `out_unused[..*out_len]`
///   holds the ascending unused group indices.
/// - `1`: `out_capacity` is smaller than the required count; `*out_len` receives
///   the required count and `out_unused` is not written.
/// - `-1`: invalid input, exceeded admission cap, null/misaligned span, or
///   overlapping buffers; neither `out_unused` nor `out_len` is written.
///
/// # Safety
/// For non-empty spans, `memberships` must reference `membership_len` initialized
/// `i64` values, `out_unused` must reference `out_capacity` writable `u32` slots,
/// and `out_len` must reference one writable `usize`. All buffers must be disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_unused_groups_v1(
    group_count: usize,
    memberships: *const i64,
    membership_len: usize,
    out_unused: *mut u32,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if group_count > MAX_GROUPS || membership_len > MAX_MEMBERSHIPS || out_capacity > MAX_GROUPS {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(memberships_slice) = (unsafe { checked_slice(memberships, membership_len) }) else {
        return ERR_INVALID;
    };
    if !raw_span_is_valid(out_unused.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    if ranges_overlap(
        memberships,
        membership_len,
        out_unused.cast_const(),
        out_capacity,
    ) || ranges_overlap(memberships, membership_len, out_len.cast_const(), 1)
        || ranges_overlap(
            out_unused.cast_const(),
            out_capacity,
            out_len.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }
    let Some(unused) = unused_group_indices(group_count, memberships_slice) else {
        return ERR_INVALID;
    };
    let needed = unused.len();
    unsafe {
        out_len.write(needed);
    }
    if out_capacity < needed {
        return ERR_SHORT;
    }
    if needed > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(unused.as_ptr(), out_unused, needed);
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_table_returns_empty_even_with_dangling_memberships() {
        assert_eq!(unused_group_indices(0, &[]), Some(Vec::new()));
        assert_eq!(unused_group_indices(0, &[-1, 0, 1, 99]), Some(Vec::new()));
    }

    #[test]
    fn all_unused_and_all_used_cases() {
        assert_eq!(unused_group_indices(4, &[]), Some(vec![0, 1, 2, 3]));
        assert_eq!(unused_group_indices(4, &[3, 1, 0, 2]), Some(Vec::new()));
    }

    #[test]
    fn sparse_duplicate_and_out_of_range_indices_are_deterministic() {
        let memberships = [5, -1, 2, 2, 5, 100, i64::MIN, i64::MAX, 0, 5];
        assert_eq!(
            unused_group_indices(7, &memberships),
            Some(vec![1, 3, 4, 6])
        );
    }

    #[test]
    fn linetype_table_usage_from_objects_and_layers() {
        // Linetypes A, B, C, D (0..=3). An object uses C (2), a layer uses A (0), another
        // object uses the built-in -1 and a stale 9: B and D are unused.
        assert_eq!(unused_group_indices(4, &[2, 0, -1, 9]), Some(vec![1, 3]));
        // Dropping the object references would wrongly report C unused as well.
        assert_eq!(unused_group_indices(4, &[0]), Some(vec![1, 2, 3]));
        // Every linetype referenced, some more than once: nothing to purge.
        assert_eq!(
            unused_group_indices(4, &[3, 2, 1, 0, 0, 3]),
            Some(Vec::new())
        );
    }

    #[test]
    fn material_table_usage_from_objects_and_layers() {
        // Four materials; objects refer to [2, 2, 99, -1] (99 is stale, -1 is "no material")
        // and a layer to [0]: B and D (1 and 3) are unused.
        assert_eq!(
            unused_group_indices(4, &[2, 2, 99, -1, 0]),
            Some(vec![1, 3])
        );
        // Ignoring the layer reference would wrongly report A (0) as unused too.
        assert_eq!(
            unused_group_indices(4, &[2, 2, 99, -1]),
            Some(vec![0, 1, 3])
        );
        // An empty table gives an empty result whatever the references.
        assert_eq!(
            unused_group_indices(0, &[2, 2, 99, -1, 0]),
            Some(Vec::new())
        );
    }

    #[test]
    fn admission_bounds_reject_oversized_inputs() {
        assert_eq!(unused_group_indices(MAX_GROUPS + 1, &[]), None);
        let huge = [0i64; 1];
        let mut out_len = 777usize;
        let mut out_buf = [0xDEAD_BEEFu32; 4];
        let rc = unsafe {
            narwhal_pure_core_unused_groups_v1(
                MAX_GROUPS + 1,
                huge.as_ptr(),
                huge.len(),
                out_buf.as_mut_ptr(),
                out_buf.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc, ERR_INVALID);
        assert_eq!(out_len, 777);
        assert_eq!(out_buf, [0xDEAD_BEEFu32; 4]);
    }

    #[test]
    fn ffi_size_query_and_short_buffer_do_not_write_output_slice() {
        let memberships = [0i64, 2, 2];
        let mut out_len = 0usize;
        let mut sentinel_buf = [0xA5A5_5A5Au32; 4];

        let rc_zero = unsafe {
            narwhal_pure_core_unused_groups_v1(
                4,
                memberships.as_ptr(),
                memberships.len(),
                std::ptr::null_mut(),
                0,
                &mut out_len,
            )
        };
        assert_eq!(rc_zero, ERR_SHORT);
        assert_eq!(out_len, 2);

        out_len = 0;
        let rc_short = unsafe {
            narwhal_pure_core_unused_groups_v1(
                4,
                memberships.as_ptr(),
                memberships.len(),
                sentinel_buf.as_mut_ptr(),
                1,
                &mut out_len,
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(out_len, 2);
        assert_eq!(sentinel_buf, [0xA5A5_5A5Au32; 4]);

        let rc_ok = unsafe {
            narwhal_pure_core_unused_groups_v1(
                4,
                memberships.as_ptr(),
                memberships.len(),
                sentinel_buf.as_mut_ptr(),
                sentinel_buf.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(out_len, 2);
        assert_eq!(&sentinel_buf[..2], &[1, 3]);
        assert_eq!(&sentinel_buf[2..], &[0xA5A5_5A5A, 0xA5A5_5A5A]);
    }

    #[test]
    fn ffi_rejects_null_misaligned_and_overlapping_buffers_without_writing() {
        let memberships = [1i64, 3];
        let mut out_len = 999usize;
        let mut out_buf = [0x1122_3344u32; 4];

        unsafe {
            assert_eq!(
                narwhal_pure_core_unused_groups_v1(
                    4,
                    memberships.as_ptr(),
                    memberships.len(),
                    out_buf.as_mut_ptr(),
                    out_buf.len(),
                    std::ptr::null_mut(),
                ),
                ERR_INVALID
            );
            assert_eq!(
                narwhal_pure_core_unused_groups_v1(
                    4,
                    std::ptr::null(),
                    1,
                    out_buf.as_mut_ptr(),
                    out_buf.len(),
                    &mut out_len,
                ),
                ERR_INVALID
            );
            assert_eq!(out_len, 999);
            assert_eq!(out_buf, [0x1122_3344u32; 4]);

            assert_eq!(
                narwhal_pure_core_unused_groups_v1(
                    4,
                    memberships.as_ptr(),
                    memberships.len(),
                    std::ptr::null_mut(),
                    4,
                    &mut out_len,
                ),
                ERR_INVALID
            );
            assert_eq!(out_len, 999);

            // Overlapping memberships and out_unused
            let mut shared = [0i64; 4];
            let rc_overlap = narwhal_pure_core_unused_groups_v1(
                4,
                shared.as_ptr(),
                2,
                shared.as_mut_ptr().cast::<u32>(),
                4,
                &mut out_len,
            );
            assert_eq!(rc_overlap, ERR_INVALID);
            assert_eq!(out_len, 999);
            assert_eq!(shared, [0i64; 4]);

            // Overlapping out_unused and out_len
            let mut raw = [0usize; 4];
            let rc_out_overlap = narwhal_pure_core_unused_groups_v1(
                2,
                std::ptr::null(),
                0,
                raw.as_mut_ptr().cast::<u32>(),
                2,
                raw.as_mut_ptr(),
            );
            assert_eq!(rc_out_overlap, ERR_INVALID);
            assert_eq!(raw, [0usize; 4]);

            // Overlapping memberships and out_len
            let mut m_and_len = [1i64; 2];
            let rc_mlen_overlap = narwhal_pure_core_unused_groups_v1(
                2,
                m_and_len.as_ptr(),
                2,
                out_buf.as_mut_ptr(),
                out_buf.len(),
                m_and_len.as_mut_ptr().cast::<usize>(),
            );
            assert_eq!(rc_mlen_overlap, ERR_INVALID);
            assert_eq!(m_and_len, [1i64; 2]);
            assert_eq!(out_buf, [0x1122_3344u32; 4]);
        }
    }

    #[test]
    fn ffi_handles_zero_groups_with_null_out_buffer() {
        let mut out_len = 55usize;
        let rc = unsafe {
            narwhal_pure_core_unused_groups_v1(
                0,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut out_len,
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(out_len, 0);
    }

    // Ported from spike/test_purge_groups.py: a seeded sweep against the
    // independent definition "indices in 0..count that no in-range membership names".
    #[test]
    fn seeded_sweep_matches_independent_unused_definition() {
        let mut seed = 20_260_607_u64;
        let mut next = |lo: i64, hi: i64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            lo + ((seed >> 33) % (hi - lo + 1) as u64) as i64
        };
        for _ in 0..25 {
            let count = next(0, 64);
            let len = next(0, 128);
            let memberships: Vec<i64> = (0..len).map(|_| next(-8, count + 8)).collect();
            let want: Vec<u32> = (0..count)
                .filter(|i| !memberships.contains(i))
                .map(|i| i as u32)
                .collect();
            assert_eq!(
                unused_group_indices(count as usize, &memberships),
                Some(want)
            );
        }
        assert_eq!(unused_group_indices(0, &[-1, 0, 1, 999]), Some(vec![]));
        assert_eq!(unused_group_indices(4, &[3, 2, 1, 0]), Some(vec![]));
    }

    #[test]
    fn large_sparse_table_preserves_order() {
        let count = 10_000usize;
        let memberships: Vec<i64> = (0..count as i64)
            .filter(|i| i % 3 == 0)
            .chain([-5, 10_000, 10_001, 0, 3])
            .collect();
        let mut out = vec![0u32; count];
        let mut out_len = 0usize;
        let rc = unsafe {
            narwhal_pure_core_unused_groups_v1(
                count,
                memberships.as_ptr(),
                memberships.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc, OK);
        let expected: Vec<u32> = (0..count as u32).filter(|i| i % 3 != 0).collect();
        assert_eq!(out_len, expected.len());
        assert_eq!(&out[..out_len], expected.as_slice());
    }

    #[test]
    fn ffi_accepts_uninitialized_output_buffers_for_short_and_ok() {
        use std::mem::MaybeUninit;

        let memberships = [0i64, 2];
        let mut out_len = MaybeUninit::<usize>::uninit();
        let mut out_buf = [MaybeUninit::<u32>::uninit(); 4];

        let rc_short = unsafe {
            narwhal_pure_core_unused_groups_v1(
                4,
                memberships.as_ptr(),
                memberships.len(),
                out_buf.as_mut_ptr().cast::<u32>(),
                1,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { out_len.assume_init() }, 2);

        let mut out_len_ok = MaybeUninit::<usize>::uninit();
        let rc_ok = unsafe {
            narwhal_pure_core_unused_groups_v1(
                4,
                memberships.as_ptr(),
                memberships.len(),
                out_buf.as_mut_ptr().cast::<u32>(),
                out_buf.len(),
                out_len_ok.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        let written = unsafe { out_len_ok.assume_init() };
        assert_eq!(written, 2);
        assert_eq!(unsafe { out_buf[0].assume_init() }, 1);
        assert_eq!(unsafe { out_buf[1].assume_init() }, 3);
    }
}
