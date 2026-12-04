//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Stable deduplication and set operations for `SelAll` / `SelNone` / `Invert`.
//!
//! Replaces the Python logic in `narwhal3d/sel_commands.py` (`_names`,
//! `sel_all`, `sel_none`, `invert`). Callers perform document visibility/lock
//! filtering and pass packed UTF-8 name arrays; Rust owns stable first-seen
//! deduplication and set difference, returning kept indices in document order.
//!
//! Every pointer, length, capacity, admission bound, and buffer non-overlap
//! check completes before any output memory is written.

use std::collections::HashSet;
use std::mem::{align_of, size_of};

pub const SEL_COMMANDS_ABI_IDENTITY: u32 = 1;

/// Conservative admission limits (OURS). Checked before forming slices.
pub(crate) const MAX_NAMES: usize = 1_000_000;
pub(crate) const MAX_CONCAT_BYTES: usize = 64 * 1024 * 1024;

pub const OK: i32 = 0;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_SIZE: i32 = -3;
pub const ERR_BOUND: i32 = -4;

fn span_bytes<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn disjoint(ranges: &[(usize, usize)]) -> bool {
    ranges.iter().enumerate().all(|(i, &(a0, a1))| {
        a0 == a1
            || ranges[i + 1..]
                .iter()
                .all(|&(b0, b1)| b0 == b1 || a1 <= b0 || b1 <= a0)
    })
}

struct Prepared<'a> {
    values: Vec<&'a [u8]>,
    concat_range: (usize, usize),
    lens_range: (usize, usize),
}

unsafe fn prepare<'a>(
    concat: *const u8,
    concat_len: usize,
    lens: *const i64,
    count: usize,
) -> Result<Prepared<'a>, i32> {
    if count > MAX_NAMES || concat_len > MAX_CONCAT_BYTES {
        return Err(ERR_BOUND);
    }
    let concat_range = span_bytes(concat, concat_len).ok_or(ERR_NULL)?;
    let lens_range = span_bytes(lens, count).ok_or(ERR_NULL)?;
    let bytes = unsafe { crate::checked_slice(concat, concat_len) }.ok_or(ERR_NULL)?;
    let lengths = unsafe { crate::checked_slice(lens, count) }.ok_or(ERR_NULL)?;
    let mut values = Vec::with_capacity(count);
    let mut offset = 0usize;
    for &raw in lengths {
        let len = usize::try_from(raw).map_err(|_| ERR_INPUT)?;
        let end = offset.checked_add(len).ok_or(ERR_INPUT)?;
        if end > bytes.len() {
            return Err(ERR_INPUT);
        }
        values.push(&bytes[offset..end]);
        offset = end;
    }
    if offset != bytes.len() {
        return Err(ERR_INPUT);
    }
    Ok(Prepared {
        values,
        concat_range,
        lens_range,
    })
}

/// Deduplicate `names` preserving first-seen document order, returning kept indices.
pub fn dedup_indices(names: &[&[u8]]) -> Vec<usize> {
    let mut seen = HashSet::with_capacity(names.len());
    let mut out = Vec::with_capacity(names.len());
    for (idx, &name) in names.iter().enumerate() {
        if seen.insert(name) {
            out.push(idx);
        }
    }
    out
}

/// Deduplicate `all_names` in first-seen document order while excluding any
/// name present in `selected`. Names in `selected` absent from `all_names`
/// (e.g. deleted or hidden objects) are ignored and never re-selected.
pub fn invert_indices(all_names: &[&[u8]], selected: &[&[u8]]) -> Vec<usize> {
    let selected_set: HashSet<&[u8]> = selected.iter().copied().collect();
    let mut seen = HashSet::with_capacity(all_names.len());
    let mut out = Vec::with_capacity(all_names.len());
    for (idx, &name) in all_names.iter().enumerate() {
        if !selected_set.contains(name) && seen.insert(name) {
            out.push(idx);
        }
    }
    out
}

unsafe fn write_indices(
    kept: &[usize],
    input_ranges: &[(usize, usize)],
    out_indices: *mut u64,
    out_capacity: usize,
    out_count: *mut u64,
) -> i32 {
    let Some(out_range) = span_bytes(out_indices.cast_const(), out_capacity) else {
        return ERR_NULL;
    };
    let Some(count_range) = span_bytes(out_count.cast_const(), 1) else {
        return ERR_NULL;
    };
    if out_count.is_null() {
        return ERR_NULL;
    }
    let mut ranges = Vec::with_capacity(input_ranges.len() + 2);
    ranges.extend_from_slice(input_ranges);
    ranges.push(out_range);
    ranges.push(count_range);
    if !disjoint(&ranges) {
        return ERR_INPUT;
    }
    let Some(output) = (unsafe { crate::checked_slice_mut(out_indices, out_capacity) }) else {
        return ERR_NULL;
    };
    let Some(count_slot) = (unsafe { crate::checked_slice_mut(out_count, 1) }) else {
        return ERR_NULL;
    };
    if out_capacity < kept.len() {
        return ERR_SIZE;
    }
    for (slot, &idx) in kept.iter().enumerate() {
        output[slot] = idx as u64;
    }
    count_slot[0] = kept.len() as u64;
    OK
}

/// Return the stable ABI version for the `sel_commands` exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_sel_commands_abi_version() -> u32 {
    SEL_COMMANDS_ABI_IDENTITY
}

/// Validate a `SelNone` command call and write 0 to `*out_count`.
///
/// # Safety
///
/// `out_count` must be non-null, 8-byte aligned, and writable for one `u64`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sel_none_v1(out_count: *mut u64) -> i32 {
    if out_count.is_null() {
        return ERR_NULL;
    }
    let Some(count_slot) = (unsafe { crate::checked_slice_mut(out_count, 1) }) else {
        return ERR_NULL;
    };
    count_slot[0] = 0;
    OK
}

/// Stable first-seen deduplication for `_names` and `SelAll`.
///
/// # Safety
///
/// Input spans must be readable for their declared lengths; `out_indices` must
/// be writable for `out_capacity` `u64` values; `out_count` must be non-null,
/// aligned, and writable for one `u64`; output buffers must not overlap inputs
/// or each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sel_dedup_v1(
    concat: *const u8,
    concat_len: usize,
    lens: *const i64,
    count: usize,
    out_indices: *mut u64,
    out_capacity: usize,
    out_count: *mut u64,
) -> i32 {
    let prepared = match unsafe { prepare(concat, concat_len, lens, count) } {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let kept = dedup_indices(&prepared.values);
    unsafe {
        write_indices(
            &kept,
            &[prepared.concat_range, prepared.lens_range],
            out_indices,
            out_capacity,
            out_count,
        )
    }
}

/// Stable first-seen deduplicated set difference for `Invert`.
///
/// # Safety
///
/// Input spans must be readable for their declared lengths; `out_indices` must
/// be writable for `out_capacity` `u64` values; `out_count` must be non-null,
/// aligned, and writable for one `u64`; output buffers must not overlap inputs
/// or each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sel_invert_v1(
    all_concat: *const u8,
    all_concat_len: usize,
    all_lens: *const i64,
    all_count: usize,
    sel_concat: *const u8,
    sel_concat_len: usize,
    sel_lens: *const i64,
    sel_count: usize,
    out_indices: *mut u64,
    out_capacity: usize,
    out_count: *mut u64,
) -> i32 {
    let all = match unsafe { prepare(all_concat, all_concat_len, all_lens, all_count) } {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let selected = match unsafe { prepare(sel_concat, sel_concat_len, sel_lens, sel_count) } {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let kept = invert_indices(&all.values, &selected.values);
    unsafe {
        write_indices(
            &kept,
            &[
                all.concat_range,
                all.lens_range,
                selected.concat_range,
                selected.lens_range,
            ],
            out_indices,
            out_capacity,
            out_count,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(items: &[&str]) -> (Vec<u8>, Vec<i64>) {
        let mut concat = Vec::new();
        let mut lens = Vec::with_capacity(items.len());
        for s in items {
            concat.extend_from_slice(s.as_bytes());
            lens.push(s.len() as i64);
        }
        (concat, lens)
    }

    #[test]
    fn dedup_preserves_first_seen_order_unicode_and_empty_names() {
        let input: Vec<&[u8]> = vec![
            b"Line_01",
            "曲線α".as_bytes(),
            b"Line_01",
            b"",
            "🎨".as_bytes(),
            "曲線α".as_bytes(),
            b"line_01",
            b"",
        ];
        assert_eq!(dedup_indices(&input), vec![0, 1, 3, 4, 6]);
    }

    #[test]
    fn invert_preserves_order_ignores_deleted_and_dedups() {
        let all: Vec<&[u8]> = vec![
            b"A",
            "β".as_bytes(),
            b"A",
            b"C",
            "日本語".as_bytes(),
            b"C",
            b"d",
        ];
        let selected: Vec<&[u8]> = vec!["β".as_bytes(), b"DeletedObj", b"C", b"DeletedObj"];
        assert_eq!(invert_indices(&all, &selected), vec![0, 4, 6]);
    }

    #[test]
    fn invert_with_empty_selection_returns_deduped_document_order() {
        let all: Vec<&[u8]> = vec![b"Z", b"A", b"Z", b"M"];
        assert_eq!(invert_indices(&all, &[]), vec![0, 1, 3]);
    }

    #[test]
    fn ffi_abi_and_sel_none_contracts() {
        assert_eq!(narwhal_pure_core_sel_commands_abi_version(), 1);
        let mut out_count = 99u64;
        assert_eq!(unsafe { narwhal_pure_core_sel_none_v1(&mut out_count) }, OK);
        assert_eq!(out_count, 0);
        assert_eq!(
            unsafe { narwhal_pure_core_sel_none_v1(std::ptr::null_mut()) },
            ERR_NULL
        );
    }

    #[test]
    fn ffi_dedup_and_invert_roundtrip_including_empty_strings() {
        let items = ["Obj1", "", "Ωmega", "Obj1", "", "Obj2"];
        let (c, l) = pack(&items);
        let mut out = [u64::MAX; 6];
        let mut out_count = u64::MAX;
        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                c.as_ptr(),
                c.len(),
                l.as_ptr(),
                items.len(),
                out.as_mut_ptr(),
                out.len(),
                &mut out_count,
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(out_count, 4);
        assert_eq!(&out[..4], &[0, 1, 2, 5]);

        let sel = ["", "Missing", "Ωmega"];
        let (sc, sl) = pack(&sel);
        let mut inv_out = [u64::MAX; 6];
        let mut inv_count = u64::MAX;
        let rc = unsafe {
            narwhal_pure_core_sel_invert_v1(
                c.as_ptr(),
                c.len(),
                l.as_ptr(),
                items.len(),
                sc.as_ptr(),
                sc.len(),
                sl.as_ptr(),
                sel.len(),
                inv_out.as_mut_ptr(),
                inv_out.len(),
                &mut inv_count,
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(inv_count, 2);
        assert_eq!(&inv_out[..2], &[0, 5]);
    }

    #[test]
    fn ffi_empty_inputs_and_all_empty_strings() {
        let mut out_count = 77u64;
        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut out_count,
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(out_count, 0);

        let lens = [0i64, 0i64];
        let mut out = [99u64; 2];
        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                std::ptr::null(),
                0,
                lens.as_ptr(),
                2,
                out.as_mut_ptr(),
                out.len(),
                &mut out_count,
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(out_count, 1);
        assert_eq!(out[0], 0);
    }

    #[test]
    fn ffi_refusals_do_not_write_outputs() {
        let items = ["A", "B", "C"];
        let (c, l) = pack(&items);

        // Short output capacity
        let mut out = [0xDEAD_BEEF_u64; 2];
        let mut out_count = 0xCAFE_BABE_u64;
        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                c.as_ptr(),
                c.len(),
                l.as_ptr(),
                items.len(),
                out.as_mut_ptr(),
                2,
                &mut out_count,
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!(out, [0xDEAD_BEEF_u64; 2]);
        assert_eq!(out_count, 0xCAFE_BABE_u64);

        // Null pointer for non-empty span
        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                std::ptr::null(),
                1,
                l.as_ptr(),
                items.len(),
                out.as_mut_ptr(),
                2,
                &mut out_count,
            )
        };
        assert_eq!(rc, ERR_NULL);
        assert_eq!(out, [0xDEAD_BEEF_u64; 2]);
        assert_eq!(out_count, 0xCAFE_BABE_u64);

        // Negative length in lens
        let bad_lens = [1i64, -1i64, 3i64];
        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                c.as_ptr(),
                c.len(),
                bad_lens.as_ptr(),
                3,
                out.as_mut_ptr(),
                2,
                &mut out_count,
            )
        };
        assert_eq!(rc, ERR_INPUT);
        assert_eq!(out_count, 0xCAFE_BABE_u64);

        // Length sum mismatch
        let short_lens = [1i64, 1i64];
        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                c.as_ptr(),
                c.len(),
                short_lens.as_ptr(),
                2,
                out.as_mut_ptr(),
                2,
                &mut out_count,
            )
        };
        assert_eq!(rc, ERR_INPUT);

        // Bound exceeded
        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                c.as_ptr(),
                c.len(),
                l.as_ptr(),
                MAX_NAMES + 1,
                out.as_mut_ptr(),
                2,
                &mut out_count,
            )
        };
        assert_eq!(rc, ERR_BOUND);

        // Aliasing / overlap between out_indices and out_count or input lens
        let mut shared = [1i64, 1i64, 1i64, 0i64];
        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                c.as_ptr(),
                c.len(),
                shared.as_ptr(),
                3,
                shared.as_mut_ptr().cast::<u64>(),
                3,
                &mut out_count,
            )
        };
        assert_eq!(rc, ERR_INPUT);
        assert_eq!(shared, [1, 1, 1, 0]);
        assert_eq!(out_count, 0xCAFE_BABE_u64);

        let rc = unsafe {
            narwhal_pure_core_sel_dedup_v1(
                c.as_ptr(),
                c.len(),
                l.as_ptr(),
                items.len(),
                &mut out_count,
                1,
                &mut out_count,
            )
        };
        assert_eq!(rc, ERR_INPUT);
        assert_eq!(out_count, 0xCAFE_BABE_u64);
    }
}
