//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure sequential filename computation for `IncrementalSave`.
//!
//! Computes the next numbered sibling filename from a current document filename
//! and a caller-supplied list of existing sibling filenames, without performing
//! any filesystem I/O. Python owns directory listing and atomic document writing.
//!
//! OURS design decisions (explicitly documented):
//! - Trailing `<space><ASCII digits>` on the stem increments the number.
//! - Width rule: `width = digits.len().max(3)` — numbers with 3 or more digits
//!   preserve their width (growing naturally on carry, e.g. `099` -> `100`,
//!   `999` -> `1000`, `25555` -> `25556`); numbers with fewer than 3 digits are
//!   incremented and zero-padded to 3 digits (`5` -> `006`).
//! - Stems without a trailing `<space><ASCII digits>` append ` 001`.
//! - Collision stepping probes up to [`MAX_COLLISION_STEPS`] (10,000) consecutive
//!   numbers and refuses explicitly if every slot is occupied.
//! - Overflowing `u64`, empty stems (e.g. `""`, `".narwhal"`, `"."`, `".."`), and
//!   path separators (`/`, `\`, NUL) are refused explicitly.

use crate::{checked_slice, raw_span_is_valid};
use std::collections::HashSet;
use std::mem::size_of;

/// FFI return code: success.
pub const OK: i32 = 0;
/// FFI return code: `out_capacity` is smaller than `*out_len`; `out_name` untouched.
pub const ERR_SHORT: i32 = 1;
/// FFI return code: invalid argument, bad span, overlap, unknown flag, or path separator.
pub const ERR_INVALID: i32 = -1;
/// FFI return code: filename has an empty stem (e.g. `""`, `".narwhal"`, `"."`, `".."`).
pub const ERR_EMPTY_STEM: i32 = -2;
/// FFI return code: sequence number cannot be represented or overflows `u64`.
pub const ERR_OVERFLOW: i32 = -3;
/// FFI return code: all [`MAX_COLLISION_STEPS`] candidate filenames already exist.
pub const ERR_COLLISION_LIMIT: i32 = -4;
/// FFI return code: input byte slice is not valid UTF-8.
pub const ERR_INVALID_UTF8: i32 = -5;

/// Policy flag: compare candidate names against existing names case-insensitively
/// (for case-insensitive filesystems such as Windows NTFS).
pub const FLAG_CASE_INSENSITIVE: u32 = 1 << 0;
/// Bitmask of all recognized policy flags.
pub const VALID_FLAGS_MASK: u32 = FLAG_CASE_INSENSITIVE;

/// OURS: Maximum collision-avoidance steps before refusing explicitly.
pub const MAX_COLLISION_STEPS: usize = 10_000;
/// OURS: Conservative admission caps for FFI buffers.
pub const MAX_FILENAME_BYTES: usize = 4096;
pub const MAX_EXISTING_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_OUT_BYTES: usize = 8192;

/// Explicit refusal reasons for [`next_incremental_name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncrementalSaveError {
    /// Filename contains path separators or NUL bytes.
    InvalidFilename,
    /// Filename has an empty stem (or is `.` / `..`).
    EmptyStem,
    /// Trailing sequence number overflows `u64` or cannot be incremented.
    NumberOverflow,
    /// Every candidate within [`MAX_COLLISION_STEPS`] already exists.
    CollisionLimitExceeded,
}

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

/// Split a basename into `(stem, ext)` where `ext` includes the leading `.` when present.
fn split_stem_ext(filename: &str) -> Result<(&str, &str), IncrementalSaveError> {
    if filename.contains('\0') || filename.contains('/') || filename.contains('\\') {
        return Err(IncrementalSaveError::InvalidFilename);
    }
    if filename.is_empty() || filename == "." || filename == ".." {
        return Err(IncrementalSaveError::EmptyStem);
    }
    match filename.rsplit_once('.') {
        Some((stem, ext_body)) => {
            if stem.is_empty() {
                return Err(IncrementalSaveError::EmptyStem);
            }
            let dot_index = stem.len();
            let _ = ext_body;
            Ok((stem, &filename[dot_index..]))
        }
        None => Ok((filename, "")),
    }
}

/// Compute the next sequentially-numbered filename beside `current_filename`.
///
/// `existing_names` is the list of sibling filenames already present in the target
/// directory. When `case_insensitive` is `true`, collision checks fold Unicode case
/// so case-insensitive filesystems never collide with a differently-cased sibling.
pub fn next_incremental_name(
    current_filename: &str,
    existing_names: &[&str],
    case_insensitive: bool,
) -> Result<String, IncrementalSaveError> {
    let (stem, ext) = split_stem_ext(current_filename)?;

    let (prefix, start_num, width) = match stem.rsplit_once(' ') {
        Some((head, digits))
            if !head.is_empty()
                && !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            let parsed = digits
                .parse::<u64>()
                .map_err(|_| IncrementalSaveError::NumberOverflow)?;
            let next = parsed
                .checked_add(1)
                .ok_or(IncrementalSaveError::NumberOverflow)?;
            let width = digits.len().max(3);
            (head, next, width)
        }
        _ => (stem, 1u64, 3usize),
    };

    if case_insensitive {
        let existing: HashSet<String> = existing_names
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase())
            .collect();
        for step in 0..MAX_COLLISION_STEPS {
            let n = start_num
                .checked_add(step as u64)
                .ok_or(IncrementalSaveError::NumberOverflow)?;
            let candidate = format!("{prefix} {n:0width$}{ext}");
            if !existing.contains(&candidate.to_lowercase()) {
                return Ok(candidate);
            }
        }
    } else {
        let existing: HashSet<&str> = existing_names
            .iter()
            .copied()
            .filter(|s| !s.is_empty())
            .collect();
        for step in 0..MAX_COLLISION_STEPS {
            let n = start_num
                .checked_add(step as u64)
                .ok_or(IncrementalSaveError::NumberOverflow)?;
            let candidate = format!("{prefix} {n:0width$}{ext}");
            if !existing.contains(candidate.as_str()) {
                return Ok(candidate);
            }
        }
    }

    Err(IncrementalSaveError::CollisionLimitExceeded)
}

/// Compute the next sequentially-numbered filename across the C ABI boundary.
///
/// `current_name[..current_name_len]` is the UTF-8 basename of the current document.
/// `existing_names_nul[..existing_names_len]` is a NUL-delimited (`\0`) UTF-8 list
/// of sibling filenames already present in the target directory (empty when `len == 0`).
///
/// Returns:
/// - `0` (`OK`): success; `*out_len` holds the exact UTF-8 byte length written to
///   `out_name[..*out_len]`.
/// - `1` (`ERR_SHORT`): `out_capacity` is smaller than required; `*out_len` receives
///   the exact required byte length and `out_name` is untouched.
/// - Negative error code (`ERR_INVALID`, `ERR_EMPTY_STEM`, `ERR_OVERFLOW`,
///   `ERR_COLLISION_LIMIT`, `ERR_INVALID_UTF8`): refused; neither `out_name` nor
///   `out_len` is written.
///
/// # Safety
/// For non-empty spans, `current_name` and `existing_names_nul` must reference valid
/// initialized `u8` slices, `out_name` must reference `out_capacity` writable `u8`
/// bytes (which may be uninitialized), and `out_len` must reference one writable
/// `usize` (which may be uninitialized). Output buffers must not overlap each other
/// or any input buffer.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_incremental_save_name_v1(
    current_name: *const u8,
    current_name_len: usize,
    existing_names_nul: *const u8,
    existing_names_len: usize,
    flags: u32,
    out_name: *mut u8,
    out_capacity: usize,
    out_len: *mut usize,
) -> i32 {
    if (flags & !VALID_FLAGS_MASK) != 0 {
        return ERR_INVALID;
    }
    if current_name_len > MAX_FILENAME_BYTES
        || existing_names_len > MAX_EXISTING_BYTES
        || out_capacity > MAX_OUT_BYTES
    {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_name.cast_const(), out_capacity) {
        return ERR_INVALID;
    }
    let Some(current_bytes) = (unsafe { checked_slice(current_name, current_name_len) }) else {
        return ERR_INVALID;
    };
    let Some(existing_bytes) = (unsafe { checked_slice(existing_names_nul, existing_names_len) })
    else {
        return ERR_INVALID;
    };

    if ranges_overlap(
        current_name,
        current_name_len,
        out_name.cast_const(),
        out_capacity,
    ) || ranges_overlap(current_name, current_name_len, out_len.cast_const(), 1)
        || ranges_overlap(
            existing_names_nul,
            existing_names_len,
            out_name.cast_const(),
            out_capacity,
        )
        || ranges_overlap(
            existing_names_nul,
            existing_names_len,
            out_len.cast_const(),
            1,
        )
        || ranges_overlap(out_name.cast_const(), out_capacity, out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }

    let Ok(current_str) = std::str::from_utf8(current_bytes) else {
        return ERR_INVALID_UTF8;
    };
    let Ok(existing_str) = std::str::from_utf8(existing_bytes) else {
        return ERR_INVALID_UTF8;
    };

    let existing_list: Vec<&str> = if existing_str.is_empty() {
        Vec::new()
    } else {
        existing_str.split('\0').filter(|s| !s.is_empty()).collect()
    };

    let case_insensitive = (flags & FLAG_CASE_INSENSITIVE) != 0;
    let next = match next_incremental_name(current_str, &existing_list, case_insensitive) {
        Ok(name) => name,
        Err(IncrementalSaveError::InvalidFilename) => return ERR_INVALID,
        Err(IncrementalSaveError::EmptyStem) => return ERR_EMPTY_STEM,
        Err(IncrementalSaveError::NumberOverflow) => return ERR_OVERFLOW,
        Err(IncrementalSaveError::CollisionLimitExceeded) => return ERR_COLLISION_LIMIT,
    };

    let needed = next.len();
    if needed > MAX_OUT_BYTES {
        return ERR_INVALID;
    }
    unsafe {
        out_len.write(needed);
    }
    if out_capacity < needed {
        return ERR_SHORT;
    }
    if needed > 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(next.as_ptr(), out_name, needed);
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn numbering_rules_match_issue_specification() {
        assert_eq!(
            next_incremental_name("Mouse 25555", &[], false),
            Ok("Mouse 25556".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse 25555.3dm", &[], false),
            Ok("Mouse 25556.3dm".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse 5", &[], false),
            Ok("Mouse 006".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse 5.narwhal", &[], false),
            Ok("Mouse 006.narwhal".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse 099", &[], false),
            Ok("Mouse 100".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse 099.3dm", &[], false),
            Ok("Mouse 100.3dm".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse 999.narwhal", &[], false),
            Ok("Mouse 1000.narwhal".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse", &[], false),
            Ok("Mouse 001".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse.3dm", &[], false),
            Ok("Mouse 001.3dm".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse.narwhal", &[], false),
            Ok("Mouse 001.narwhal".to_string())
        );
        assert_eq!(
            next_incremental_name("Mouse v2.narwhal", &[], false),
            Ok("Mouse v2 001.narwhal".to_string())
        );
    }

    #[test]
    fn unicode_stems_preserved_for_native_and_3dm() {
        assert_eq!(
            next_incremental_name("Café 5.3dm", &[], false),
            Ok("Café 006.3dm".to_string())
        );
        assert_eq!(
            next_incremental_name("模型.narwhal", &[], false),
            Ok("模型 001.narwhal".to_string())
        );
        assert_eq!(
            next_incremental_name("Straße 099.narwhal", &[], false),
            Ok("Straße 100.narwhal".to_string())
        );
    }

    #[test]
    fn collision_stepping_skips_occupied_names_and_enforces_bound() {
        assert_eq!(
            next_incremental_name("A 001.narwhal", &["A 001.narwhal", "A 002.narwhal"], false),
            Ok("A 003.narwhal".to_string())
        );
        assert_eq!(
            next_incremental_name("A 001.narwhal", &["a 002.NARWHAL"], true),
            Ok("A 003.narwhal".to_string())
        );
        // Case-sensitive mode does not treat differently-cased name as collision.
        assert_eq!(
            next_incremental_name("A 001.narwhal", &["a 002.NARWHAL"], false),
            Ok("A 002.narwhal".to_string())
        );

        // Exhaust all MAX_COLLISION_STEPS candidates -> explicit refusal.
        let occupied: Vec<String> = (1..=MAX_COLLISION_STEPS)
            .map(|i| format!("Full {i:03}.narwhal"))
            .collect();
        let occupied_refs: Vec<&str> = occupied.iter().map(String::as_str).collect();
        assert_eq!(
            next_incremental_name("Full.narwhal", &occupied_refs, false),
            Err(IncrementalSaveError::CollisionLimitExceeded)
        );
    }

    #[test]
    fn refuses_empty_stems_path_separators_and_overflow() {
        for bad in ["", ".narwhal", ".3dm", ".", ".."] {
            assert_eq!(
                next_incremental_name(bad, &[], false),
                Err(IncrementalSaveError::EmptyStem),
                "expected EmptyStem for {bad:?}"
            );
        }
        for bad in ["a/b.narwhal", "a\\b.narwhal", "a\0b.narwhal"] {
            assert_eq!(
                next_incremental_name(bad, &[], false),
                Err(IncrementalSaveError::InvalidFilename),
                "expected InvalidFilename for {bad:?}"
            );
        }
        let max_u64 = format!("Mouse {}.narwhal", u64::MAX);
        assert_eq!(
            next_incremental_name(&max_u64, &[], false),
            Err(IncrementalSaveError::NumberOverflow)
        );
        assert_eq!(
            next_incremental_name("Mouse 99999999999999999999999999999.narwhal", &[], false),
            Err(IncrementalSaveError::NumberOverflow)
        );
        let near_max = format!("Mouse {}.narwhal", u64::MAX - 1);
        assert_eq!(
            next_incremental_name(&near_max, &[max_u64.as_str()], false),
            Err(IncrementalSaveError::NumberOverflow)
        );
    }

    #[test]
    fn ffi_maybeuninit_capacity_and_roundtrip_contract() {
        let current = "Café 5.3dm";
        let existing = "Café 006.3dm\0Café 007.3dm";

        // 1. Zero-capacity size probe with MaybeUninit out_len and null out_name.
        let mut out_len = MaybeUninit::<usize>::uninit();
        let rc_probe = unsafe {
            narwhal_pure_core_incremental_save_name_v1(
                current.as_ptr(),
                current.len(),
                existing.as_ptr(),
                existing.len(),
                0,
                std::ptr::null_mut(),
                0,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_probe, ERR_SHORT);
        let needed = unsafe { out_len.assume_init() };
        assert_eq!(needed, "Café 008.3dm".len());

        // 2. Undersized buffer does not write into out_name.
        let mut sentinel = [0xA5u8; 32];
        let mut short_len = MaybeUninit::<usize>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_incremental_save_name_v1(
                current.as_ptr(),
                current.len(),
                existing.as_ptr(),
                existing.len(),
                0,
                sentinel.as_mut_ptr(),
                needed - 1,
                short_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { short_len.assume_init() }, needed);
        assert_eq!(sentinel, [0xA5u8; 32]);

        // 3. MaybeUninit output buffer writes exact UTF-8 bytes.
        let mut uninit_buf = [MaybeUninit::<u8>::uninit(); 64];
        let mut final_len = MaybeUninit::<usize>::uninit();
        let rc_ok = unsafe {
            narwhal_pure_core_incremental_save_name_v1(
                current.as_ptr(),
                current.len(),
                existing.as_ptr(),
                existing.len(),
                0,
                uninit_buf.as_mut_ptr().cast::<u8>(),
                uninit_buf.len(),
                final_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        let written = unsafe { final_len.assume_init() };
        assert_eq!(written, needed);
        let slice =
            unsafe { std::slice::from_raw_parts(uninit_buf.as_ptr().cast::<u8>(), written) };
        assert_eq!(std::str::from_utf8(slice), Ok("Café 008.3dm"));
    }

    #[test]
    fn ffi_rejects_overlap_nulls_invalid_utf8_and_bad_flags_without_writing() {
        let mut out_len = 999usize;
        let mut out_buf = [0x5Au8; 64];

        unsafe {
            // Null out_len
            assert_eq!(
                narwhal_pure_core_incremental_save_name_v1(
                    b"A.narwhal".as_ptr(),
                    9,
                    std::ptr::null(),
                    0,
                    0,
                    out_buf.as_mut_ptr(),
                    out_buf.len(),
                    std::ptr::null_mut(),
                ),
                ERR_INVALID
            );
            // Null current_name with non-zero len
            assert_eq!(
                narwhal_pure_core_incremental_save_name_v1(
                    std::ptr::null(),
                    4,
                    std::ptr::null(),
                    0,
                    0,
                    out_buf.as_mut_ptr(),
                    out_buf.len(),
                    &mut out_len,
                ),
                ERR_INVALID
            );
            // Null existing_names with non-zero len
            assert_eq!(
                narwhal_pure_core_incremental_save_name_v1(
                    b"A.narwhal".as_ptr(),
                    9,
                    std::ptr::null(),
                    3,
                    0,
                    out_buf.as_mut_ptr(),
                    out_buf.len(),
                    &mut out_len,
                ),
                ERR_INVALID
            );
            // Null out_name with non-zero capacity
            assert_eq!(
                narwhal_pure_core_incremental_save_name_v1(
                    b"A.narwhal".as_ptr(),
                    9,
                    std::ptr::null(),
                    0,
                    0,
                    std::ptr::null_mut(),
                    16,
                    &mut out_len,
                ),
                ERR_INVALID
            );
            // Unknown flag bits
            assert_eq!(
                narwhal_pure_core_incremental_save_name_v1(
                    b"A.narwhal".as_ptr(),
                    9,
                    std::ptr::null(),
                    0,
                    1 << 5,
                    out_buf.as_mut_ptr(),
                    out_buf.len(),
                    &mut out_len,
                ),
                ERR_INVALID
            );
            // Invalid UTF-8 in current_name
            let bad_utf8 = [0xFFu8, 0xFE, b'.', b'3', b'd', b'm'];
            assert_eq!(
                narwhal_pure_core_incremental_save_name_v1(
                    bad_utf8.as_ptr(),
                    bad_utf8.len(),
                    std::ptr::null(),
                    0,
                    0,
                    out_buf.as_mut_ptr(),
                    out_buf.len(),
                    &mut out_len,
                ),
                ERR_INVALID_UTF8
            );
            // Invalid UTF-8 in existing_names
            assert_eq!(
                narwhal_pure_core_incremental_save_name_v1(
                    b"A.narwhal".as_ptr(),
                    9,
                    bad_utf8.as_ptr(),
                    bad_utf8.len(),
                    0,
                    out_buf.as_mut_ptr(),
                    out_buf.len(),
                    &mut out_len,
                ),
                ERR_INVALID_UTF8
            );
            assert_eq!(out_len, 999);
            assert_eq!(out_buf, [0x5Au8; 64]);

            // Overlap: current_name and out_name
            let mut shared = *b"Mouse.narwhal                   ";
            let rc_ov1 = narwhal_pure_core_incremental_save_name_v1(
                shared.as_ptr(),
                13,
                std::ptr::null(),
                0,
                0,
                shared.as_mut_ptr(),
                shared.len(),
                &mut out_len,
            );
            assert_eq!(rc_ov1, ERR_INVALID);
            assert_eq!(out_len, 999);

            // Overlap: existing_names and out_name
            let mut shared_ex = *b"Mouse 001.narwhal               ";
            let rc_ov2 = narwhal_pure_core_incremental_save_name_v1(
                b"Mouse.narwhal".as_ptr(),
                13,
                shared_ex.as_ptr(),
                17,
                0,
                shared_ex.as_mut_ptr(),
                shared_ex.len(),
                &mut out_len,
            );
            assert_eq!(rc_ov2, ERR_INVALID);
            assert_eq!(out_len, 999);

            // Overlap: out_name and out_len
            let mut raw = [0usize; 8];
            let rc_ov3 = narwhal_pure_core_incremental_save_name_v1(
                b"Mouse.narwhal".as_ptr(),
                13,
                std::ptr::null(),
                0,
                0,
                raw.as_mut_ptr().cast::<u8>(),
                32,
                raw.as_mut_ptr(),
            );
            assert_eq!(rc_ov3, ERR_INVALID);
            assert_eq!(raw, [0usize; 8]);
        }
    }
}
