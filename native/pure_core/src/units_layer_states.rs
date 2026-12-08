//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure custom unit-scale validation/conversion and layer-state `.3dm` import
//! validation and collision/merge planning for `Units` and `LayerStateManager`.
//!
//! OURS:
//! - Custom unit scale (`meters_per_custom_unit`) must be finite, strictly positive,
//!   and remain finite when scaled to millimetres (`* 1000.0`).
//! - Layer-state import collision policy: names are matched case-insensitively after
//!   trimming whitespace; existing states are preserved without overwriting on clash,
//!   non-colliding incoming states are merged in source order, and skipped clashes
//!   are reported explicitly by name.

use crate::{checked_slice, python_text::is_space, raw_span_is_valid};
use std::collections::HashSet;
use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_REJECTED: i32 = 2;
pub const ERR_EMPTY_INCOMING: i32 = 2;
pub const ERR_INVALID_INCOMING: i32 = 3;
pub const ERR_INVALID_EXISTING: i32 = 4;
pub const ERR_INVALID: i32 = -1;

pub const DECISION_ADD: u8 = 0;
pub const DECISION_SKIP_COLLISION: u8 = 1;

/// OURS: Conservative admission caps to bound pure-core allocations against
/// malformed or hostile inputs.
pub const MAX_LAYER_STATES: usize = 65_536;
pub const MAX_STATE_NAME_BYTES: usize = 16 * 1024;
pub const MAX_STATE_BLOB_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerStateImportError {
    Malformed,
    EmptyIncoming,
    InvalidIncoming,
    InvalidExisting,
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

/// Validate a custom unit scale in metres per custom unit and return its
/// millimetre scale (`meters_per_custom * 1000.0`).
///
/// Rejects `<= 0`, `NaN`, `Inf`, and scales whose millimetre representation
/// overflows `f64`.
pub fn validate_custom_unit_scale(meters_per_custom: f64) -> Option<f64> {
    if !meters_per_custom.is_finite() || meters_per_custom <= 0.0 {
        return None;
    }
    let scale_mm = meters_per_custom * 1000.0;
    if !scale_mm.is_finite() || scale_mm <= 0.0 {
        return None;
    }
    Some(scale_mm)
}

/// Compute a validated physical unit conversion factor `from_mm / to_mm`.
///
/// Both input scales and the resulting factor must be strictly positive and finite.
pub fn custom_unit_conversion_factor(from_mm: f64, to_mm: f64) -> Option<f64> {
    if !from_mm.is_finite() || from_mm <= 0.0 || !to_mm.is_finite() || to_mm <= 0.0 {
        return None;
    }
    let factor = from_mm / to_mm;
    if !factor.is_finite() || factor <= 0.0 {
        return None;
    }
    Some(factor)
}

/// Compute the canonical comparison key for a layer state name:
/// whitespace-trimmed and case-folded (`'ß'`/`'ẞ'` -> `"ss"`).
pub fn canonical_layer_state_key(name: &str) -> String {
    let trimmed = name.trim_matches(is_space);
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        if ch == '\u{00df}' || ch == '\u{1e9e}' {
            out.push_str("ss");
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
    out
}

/// Plan a `LayerStateManager` `.3dm` import under the `OURS:` non-overwriting
/// collision policy.
///
/// Returns one decision byte per incoming state (`DECISION_ADD` or
/// `DECISION_SKIP_COLLISION`) in incoming order.
pub fn plan_layer_state_import(
    existing_names: &[&str],
    incoming_names: &[&str],
) -> Result<Vec<u8>, LayerStateImportError> {
    if existing_names.len() > MAX_LAYER_STATES || incoming_names.len() > MAX_LAYER_STATES {
        return Err(LayerStateImportError::Malformed);
    }
    if incoming_names.is_empty() {
        return Err(LayerStateImportError::EmptyIncoming);
    }

    let mut existing_keys = HashSet::with_capacity(existing_names.len());
    for &name in existing_names {
        let key = canonical_layer_state_key(name);
        if key.is_empty() || !existing_keys.insert(key) {
            return Err(LayerStateImportError::InvalidExisting);
        }
    }

    let mut incoming_keys = HashSet::with_capacity(incoming_names.len());
    let mut decisions = Vec::with_capacity(incoming_names.len());
    for &name in incoming_names {
        let key = canonical_layer_state_key(name);
        if key.is_empty() || !incoming_keys.insert(key.clone()) {
            return Err(LayerStateImportError::InvalidIncoming);
        }
        if existing_keys.contains(&key) {
            decisions.push(DECISION_SKIP_COLLISION);
        } else {
            decisions.push(DECISION_ADD);
        }
    }
    Ok(decisions)
}

fn decode_name_blob(bytes: &[u8]) -> Option<Vec<&str>> {
    if bytes.len() < 4 {
        return None;
    }
    let count = u32::from_le_bytes(bytes[..4].try_into().ok()?) as usize;
    if count > MAX_LAYER_STATES {
        return None;
    }
    let mut offset = 4usize;
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        let header_end = offset.checked_add(4)?;
        if header_end > bytes.len() {
            return None;
        }
        let len = u32::from_le_bytes(bytes[offset..header_end].try_into().ok()?) as usize;
        if len > MAX_STATE_NAME_BYTES {
            return None;
        }
        let payload_end = header_end.checked_add(len)?;
        if payload_end > bytes.len() {
            return None;
        }
        let text = std::str::from_utf8(&bytes[header_end..payload_end]).ok()?;
        names.push(text);
        offset = payload_end;
    }
    if offset != bytes.len() {
        return None;
    }
    Some(names)
}

/// Validate a custom unit scale (metres per custom unit) and write its
/// millimetre factor (`meters_per_custom * 1000.0`) to `out_mm`.
///
/// Returns `0` on success, `2` if `meters_per_custom` is non-positive,
/// non-finite, or overflows in millimetres, and `-1` on invalid/null/misaligned
/// output pointer. On non-zero return codes `out_mm` is never written.
///
/// # Safety
/// `out_mm` must point to one writable, properly aligned `f64` slot (may be
/// uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_validate_custom_unit_scale_v1(
    meters_per_custom: f64,
    out_mm: *mut f64,
) -> i32 {
    if out_mm.is_null() || !raw_span_is_valid(out_mm.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(scale_mm) = validate_custom_unit_scale(meters_per_custom) else {
        return ERR_REJECTED;
    };
    unsafe {
        ptr::write(out_mm, scale_mm);
    }
    OK
}

/// Compute a validated unit conversion factor `from_mm / to_mm` into `out_factor`.
///
/// Returns `0` on success, `2` if either scale or the resulting factor is
/// non-positive or non-finite, and `-1` on invalid/null/misaligned output
/// pointer. On non-zero return codes `out_factor` is never written.
///
/// # Safety
/// `out_factor` must point to one writable, properly aligned `f64` slot (may be
/// uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_custom_unit_conversion_factor_v1(
    from_mm: f64,
    to_mm: f64,
    out_factor: *mut f64,
) -> i32 {
    if out_factor.is_null() || !raw_span_is_valid(out_factor.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(factor) = custom_unit_conversion_factor(from_mm, to_mm) else {
        return ERR_REJECTED;
    };
    unsafe {
        ptr::write(out_factor, factor);
    }
    OK
}

/// Plan a `LayerStateManager` import from packed UTF-8 state name blobs across
/// a C ABI boundary into caller-owned buffers.
///
/// Blob format: little-endian `u32 count`, followed by `count` entries of
/// `(u32 byte_len, UTF-8 bytes)`.
///
/// Returns:
/// - `0`: success; `*out_len` holds `incoming_count` and
///   `out_decisions[..*out_len]` holds `DECISION_ADD` (`0`) or
///   `DECISION_SKIP_COLLISION` (`1`).
/// - `1`: `out_cap < incoming_count`; `*out_len` receives `incoming_count` and
///   `out_decisions` is untouched.
/// - `2`: incoming list is empty; outputs are untouched.
/// - `3`: incoming list contains blank or duplicate names; outputs are untouched.
/// - `4`: existing list contains blank or duplicate names; outputs are untouched.
/// - `-1`: malformed blob, invalid UTF-8, exceeded cap, null/misaligned span,
///   or overlapping buffers; outputs are untouched.
///
/// # Safety
/// Input spans must reference readable bytes; `out_decisions` must reference
/// `out_cap` writable `u8` slots (may be uninitialized); `out_len` must
/// reference one writable `usize` slot (may be uninitialized). All spans must
/// be disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_plan_layer_state_import_v1(
    existing_blob: *const u8,
    existing_len: usize,
    incoming_blob: *const u8,
    incoming_len: usize,
    out_decisions: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if existing_len > MAX_STATE_BLOB_BYTES
        || incoming_len > MAX_STATE_BLOB_BYTES
        || out_cap > MAX_LAYER_STATES
    {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_decisions.cast_const(), out_cap) {
        return ERR_INVALID;
    }
    if ranges_overlap(
        existing_blob,
        existing_len,
        out_decisions.cast_const(),
        out_cap,
    ) || ranges_overlap(existing_blob, existing_len, out_len.cast_const(), 1)
        || ranges_overlap(
            incoming_blob,
            incoming_len,
            out_decisions.cast_const(),
            out_cap,
        )
        || ranges_overlap(incoming_blob, incoming_len, out_len.cast_const(), 1)
        || ranges_overlap(out_decisions.cast_const(), out_cap, out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let Some(existing_bytes) = (unsafe { checked_slice(existing_blob, existing_len) }) else {
        return ERR_INVALID;
    };
    let Some(incoming_bytes) = (unsafe { checked_slice(incoming_blob, incoming_len) }) else {
        return ERR_INVALID;
    };
    let Some(existing_names) = decode_name_blob(existing_bytes) else {
        return ERR_INVALID;
    };
    let Some(incoming_names) = decode_name_blob(incoming_bytes) else {
        return ERR_INVALID;
    };

    let decisions = match plan_layer_state_import(&existing_names, &incoming_names) {
        Ok(d) => d,
        Err(LayerStateImportError::EmptyIncoming) => return ERR_EMPTY_INCOMING,
        Err(LayerStateImportError::InvalidIncoming) => return ERR_INVALID_INCOMING,
        Err(LayerStateImportError::InvalidExisting) => return ERR_INVALID_EXISTING,
        Err(LayerStateImportError::Malformed) => return ERR_INVALID,
    };

    let needed = decisions.len();
    unsafe {
        ptr::write(out_len, needed);
    }
    if out_cap < needed {
        return ERR_SHORT;
    }
    if needed > 0 {
        unsafe {
            ptr::copy_nonoverlapping(decisions.as_ptr(), out_decisions, needed);
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn pack_names(names: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(names.len() as u32).to_le_bytes());
        for &name in names {
            out.extend_from_slice(&(name.len() as u32).to_le_bytes());
            out.extend_from_slice(name.as_bytes());
        }
        out
    }

    #[test]
    fn custom_unit_scale_validation_and_conversion() {
        assert_eq!(validate_custom_unit_scale(0.25), Some(250.0));
        assert_eq!(validate_custom_unit_scale(1.0), Some(1000.0));
        assert_eq!(validate_custom_unit_scale(0.0), None);
        assert_eq!(validate_custom_unit_scale(-0.0), None);
        assert_eq!(validate_custom_unit_scale(-2.5), None);
        assert_eq!(validate_custom_unit_scale(f64::NAN), None);
        assert_eq!(validate_custom_unit_scale(f64::INFINITY), None);
        assert_eq!(validate_custom_unit_scale(f64::NEG_INFINITY), None);
        assert_eq!(validate_custom_unit_scale(1e308), None);

        assert_eq!(custom_unit_conversion_factor(500.0, 250.0), Some(2.0));
        assert_eq!(custom_unit_conversion_factor(1.0, 500.0), Some(0.002));
        assert_eq!(custom_unit_conversion_factor(0.0, 1.0), None);
        assert_eq!(custom_unit_conversion_factor(1.0, 0.0), None);
        assert_eq!(custom_unit_conversion_factor(f64::NAN, 1.0), None);
        assert_eq!(custom_unit_conversion_factor(1e308, 1e-10), None);
    }

    #[test]
    fn custom_unit_ffi_maybe_uninit_and_refusals() {
        let mut out_mm = MaybeUninit::<f64>::uninit();
        let rc =
            unsafe { narwhal_pure_core_validate_custom_unit_scale_v1(0.5, out_mm.as_mut_ptr()) };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { out_mm.assume_init() }, 500.0);

        let mut sentinel: f64 = -99.5;
        for bad in [
            0.0,
            -0.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            1e308,
        ] {
            let rc_bad =
                unsafe { narwhal_pure_core_validate_custom_unit_scale_v1(bad, &mut sentinel) };
            assert_eq!(rc_bad, ERR_REJECTED);
            assert_eq!(sentinel, -99.5);
        }
        assert_eq!(
            unsafe { narwhal_pure_core_validate_custom_unit_scale_v1(1.0, ptr::null_mut()) },
            ERR_INVALID
        );

        let mut out_factor = MaybeUninit::<f64>::uninit();
        let rc_f = unsafe {
            narwhal_pure_core_custom_unit_conversion_factor_v1(500.0, 25.4, out_factor.as_mut_ptr())
        };
        assert_eq!(rc_f, OK);
        assert!((unsafe { out_factor.assume_init() } - (500.0 / 25.4)).abs() < 1e-12);
        assert_eq!(
            unsafe { narwhal_pure_core_custom_unit_conversion_factor_v1(1.0, 0.0, &mut sentinel) },
            ERR_REJECTED
        );
        assert_eq!(sentinel, -99.5);
        assert_eq!(
            unsafe {
                narwhal_pure_core_custom_unit_conversion_factor_v1(1.0, 1.0, ptr::null_mut())
            },
            ERR_INVALID
        );
    }

    #[test]
    fn layer_state_import_collision_policy_and_validation() {
        let decisions = plan_layer_state_import(
            &["Base", "Detail"],
            &[" base ", "Draft", "DETAIL", "Print", "Straße"],
        )
        .unwrap();
        assert_eq!(
            decisions,
            vec![
                DECISION_SKIP_COLLISION,
                DECISION_ADD,
                DECISION_SKIP_COLLISION,
                DECISION_ADD,
                DECISION_ADD,
            ]
        );

        assert_eq!(
            plan_layer_state_import(&["Base"], &[]),
            Err(LayerStateImportError::EmptyIncoming)
        );
        assert_eq!(
            plan_layer_state_import(&["Base"], &["Draft", "   "]),
            Err(LayerStateImportError::InvalidIncoming)
        );
        assert_eq!(
            plan_layer_state_import(&["Base"], &["Straße", "STRASSE"]),
            Err(LayerStateImportError::InvalidIncoming)
        );
        assert_eq!(
            plan_layer_state_import(&["Base", " base "], &["Draft"]),
            Err(LayerStateImportError::InvalidExisting)
        );
    }

    #[test]
    fn layer_state_import_ffi_maybe_uninit_short_and_ok() {
        let existing = pack_names(&["Base"]);
        let incoming = pack_names(&["base", "Draft", "Print"]);

        // Zero-capacity size query using uninitialized out_len.
        let mut out_len = MaybeUninit::<usize>::uninit();
        let rc_query = unsafe {
            narwhal_pure_core_plan_layer_state_import_v1(
                existing.as_ptr(),
                existing.len(),
                incoming.as_ptr(),
                incoming.len(),
                ptr::null_mut(),
                0,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_query, ERR_SHORT);
        assert_eq!(unsafe { out_len.assume_init() }, 3);

        // Short buffer with MaybeUninit output slots.
        let mut short_buf = [MaybeUninit::<u8>::uninit(); 2];
        let mut out_len2 = MaybeUninit::<usize>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_plan_layer_state_import_v1(
                existing.as_ptr(),
                existing.len(),
                incoming.as_ptr(),
                incoming.len(),
                short_buf.as_mut_ptr().cast::<u8>(),
                short_buf.len(),
                out_len2.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { out_len2.assume_init() }, 3);

        // Exact/sufficient capacity writes exact decisions into MaybeUninit buffer.
        let mut full_buf = [MaybeUninit::<u8>::uninit(); 4];
        let mut out_len3 = MaybeUninit::<usize>::uninit();
        let rc_ok = unsafe {
            narwhal_pure_core_plan_layer_state_import_v1(
                existing.as_ptr(),
                existing.len(),
                incoming.as_ptr(),
                incoming.len(),
                full_buf.as_mut_ptr().cast::<u8>(),
                full_buf.len(),
                out_len3.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        let n = unsafe { out_len3.assume_init() };
        assert_eq!(n, 3);
        let got: Vec<u8> = full_buf[..n]
            .iter()
            .map(|slot| unsafe { slot.assume_init() })
            .collect();
        assert_eq!(
            got,
            vec![DECISION_SKIP_COLLISION, DECISION_ADD, DECISION_ADD]
        );
    }

    #[test]
    fn layer_state_import_ffi_rejects_malformed_and_overlapping_buffers() {
        let existing = pack_names(&["Base"]);
        let incoming = pack_names(&["Draft"]);
        let mut out_buf = [0xAAu8; 4];
        let mut out_len = 0xDEADusize;

        // Overlapping input and output buffer must be refused without writes.
        let mut shared = pack_names(&["Draft"]);
        let shared_len = shared.len();
        let rc_overlap = unsafe {
            narwhal_pure_core_plan_layer_state_import_v1(
                existing.as_ptr(),
                existing.len(),
                shared.as_ptr(),
                shared_len,
                shared.as_mut_ptr(),
                1,
                &mut out_len,
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(out_len, 0xDEAD);

        // Overlapping out_decisions and out_len must be refused.
        let mut alias = [0usize; 2];
        let rc_alias = unsafe {
            narwhal_pure_core_plan_layer_state_import_v1(
                existing.as_ptr(),
                existing.len(),
                incoming.as_ptr(),
                incoming.len(),
                alias.as_mut_ptr().cast::<u8>(),
                1,
                alias.as_mut_ptr(),
            )
        };
        assert_eq!(rc_alias, ERR_INVALID);

        // Trailing bytes in blob must be refused without touching outputs.
        let mut bad_blob = pack_names(&["Draft"]);
        bad_blob.push(0);
        let rc_bad_blob = unsafe {
            narwhal_pure_core_plan_layer_state_import_v1(
                existing.as_ptr(),
                existing.len(),
                bad_blob.as_ptr(),
                bad_blob.len(),
                out_buf.as_mut_ptr(),
                out_buf.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc_bad_blob, ERR_INVALID);
        assert_eq!(out_len, 0xDEAD);
        assert_eq!(out_buf, [0xAAu8; 4]);

        // Empty incoming returns ERR_EMPTY_INCOMING without touching outputs.
        let empty = pack_names(&[]);
        let rc_empty = unsafe {
            narwhal_pure_core_plan_layer_state_import_v1(
                existing.as_ptr(),
                existing.len(),
                empty.as_ptr(),
                empty.len(),
                out_buf.as_mut_ptr(),
                out_buf.len(),
                &mut out_len,
            )
        };
        assert_eq!(rc_empty, ERR_EMPTY_INCOMING);
        assert_eq!(out_len, 0xDEAD);
        assert_eq!(out_buf, [0xAAu8; 4]);
    }
}
