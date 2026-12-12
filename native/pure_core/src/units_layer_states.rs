//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure custom unit-scale validation/conversion and layer-state `.3dm` import
//! validation and collision/merge planning for `Units` and `LayerStateManager`.
//!
//! OURS:
//! - Custom unit scale (`meters_per_custom_unit`) must be finite, strictly positive,
//!   and within the explicit physical range `[MIN_CUSTOM_UNIT_SCALE_M, MAX_CUSTOM_UNIT_SCALE_M]`
//!   (`[1e-9, 1e9]` metres per custom unit, nanometre to gigametre scale) so neither
//!   millimetre representation (`* 1000.0`) nor cross-unit conversion overflows `f64`.
//! - Layer-state import collision policy: names are matched case-insensitively after
//!   trimming whitespace; existing states are preserved without overwriting on clash,
//!   non-colliding incoming states are merged in source order, and skipped clashes
//!   are reported explicitly by name.
//! - Layer-state import layer-ID remapping policy: imported layer records are matched
//!   to the target document by canonical full path (`Parent::Child`, case-insensitive,
//!   segment-trimmed) first, falling back to unique leaf layer name only when no
//!   full-path match exists. Ambiguous matches (multiple target layers sharing the
//!   same full path or leaf name, or multiple source records mapping to one target
//!   layer) are refused explicitly by name with no partial import.

use crate::{checked_slice, python_text::is_space, raw_span_is_valid};
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_REJECTED: i32 = 2;
pub const ERR_EMPTY_INCOMING: i32 = 2;
pub const ERR_INVALID_INCOMING: i32 = 3;
pub const ERR_INVALID_EXISTING: i32 = 4;
pub const ERR_OUT_OF_RANGE: i32 = 5;
pub const ERR_AMBIGUOUS_TARGET: i32 = 6;
pub const ERR_AMBIGUOUS_SOURCE: i32 = 7;
pub const ERR_INVALID: i32 = -1;

pub const DECISION_ADD: u8 = 0;
pub const DECISION_SKIP_COLLISION: u8 = 1;
pub const LAYER_UNMAPPED: u32 = u32::MAX;
const ZERO_UUID: &str = "00000000-0000-0000-0000-000000000000";

/// OURS: Explicit finite physical scale bounds for custom units (metres per custom unit).
/// Covers nanometre (`1e-9` m) through gigametre (`1e9` m) scale so neither millimetre
/// conversion (`* 1000.0`) nor cross-unit conversion against any fixed-scale unit
/// overflows `f64` or collapses into subnormals.
pub const MIN_CUSTOM_UNIT_SCALE_M: f64 = 1e-9;
pub const MAX_CUSTOM_UNIT_SCALE_M: f64 = 1e9;

/// OURS: Explicit finite physical scale bounds for custom units expressed as
/// `units_per_meter` (how many custom units equal one metre, matching
/// `documentproperties/units.htm`). Covers `[1e-9, 1e9]` units/m (1 Gm to 1 nm
/// per custom unit) so `1000.0 / units_per_meter` stays finite and well-scaled.
pub const MIN_CUSTOM_UNITS_PER_METER: f64 = 1e-9;
pub const MAX_CUSTOM_UNITS_PER_METER: f64 = 1e9;

/// OURS: Conservative upper bound on UTF-8 byte length of a custom unit display name.
pub const MAX_CUSTOM_UNIT_NAME_BYTES: usize = 256;

/// OURS: Conservative admission caps to bound pure-core allocations against
/// malformed or hostile inputs.
pub const MAX_LAYER_STATES: usize = 65_536;
pub const MAX_STATE_NAME_BYTES: usize = 16 * 1024;
pub const MAX_STATE_BLOB_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomUnitScaleError {
    NonFiniteOrNonPositive,
    OutOfRange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomUnitNameError {
    Empty,
    ControlChar,
    TooLong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerStateImportError {
    Malformed,
    EmptyIncoming,
    InvalidIncoming,
    InvalidExisting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerRemapError {
    Malformed,
    AmbiguousTarget(usize),
    AmbiguousSource(usize),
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
/// millimetre scale (`meters_per_custom * 1000.0`), distinguishing
/// non-finite/non-positive inputs from out-of-range finite inputs.
///
/// Rejects `<= 0`, `NaN`, `Inf`, and finite values outside
/// `[MIN_CUSTOM_UNIT_SCALE_M, MAX_CUSTOM_UNIT_SCALE_M]` (`[1e-9, 1e9]`).
pub fn validate_custom_unit_scale_checked(
    meters_per_custom: f64,
) -> Result<f64, CustomUnitScaleError> {
    if !meters_per_custom.is_finite() || meters_per_custom <= 0.0 {
        return Err(CustomUnitScaleError::NonFiniteOrNonPositive);
    }
    if !(MIN_CUSTOM_UNIT_SCALE_M..=MAX_CUSTOM_UNIT_SCALE_M).contains(&meters_per_custom) {
        return Err(CustomUnitScaleError::OutOfRange);
    }
    let scale_mm = meters_per_custom * 1000.0;
    if !scale_mm.is_finite() || scale_mm <= 0.0 {
        return Err(CustomUnitScaleError::OutOfRange);
    }
    Ok(scale_mm)
}

/// Validate a custom unit scale in metres per custom unit and return its
/// millimetre scale (`meters_per_custom * 1000.0`).
pub fn validate_custom_unit_scale(meters_per_custom: f64) -> Option<f64> {
    validate_custom_unit_scale_checked(meters_per_custom).ok()
}

/// Validate a custom unit scale in units per metre (matching
/// `documentproperties/units.htm`) and return its millimetre scale
/// (`1000.0 / units_per_meter`), distinguishing non-finite/non-positive inputs
/// from out-of-range finite inputs.
///
/// Rejects `<= 0`, `NaN`, `Inf`, and finite values outside
/// `[MIN_CUSTOM_UNITS_PER_METER, MAX_CUSTOM_UNITS_PER_METER]` (`[1e-9, 1e9]`).
pub fn validate_custom_units_per_meter_checked(
    units_per_meter: f64,
) -> Result<f64, CustomUnitScaleError> {
    if !units_per_meter.is_finite() || units_per_meter <= 0.0 {
        return Err(CustomUnitScaleError::NonFiniteOrNonPositive);
    }
    if !(MIN_CUSTOM_UNITS_PER_METER..=MAX_CUSTOM_UNITS_PER_METER).contains(&units_per_meter) {
        return Err(CustomUnitScaleError::OutOfRange);
    }
    let scale_mm = 1000.0 / units_per_meter;
    if !scale_mm.is_finite() || scale_mm <= 0.0 {
        return Err(CustomUnitScaleError::OutOfRange);
    }
    Ok(scale_mm)
}

/// Validate a custom unit scale in units per metre and return its millimetre
/// scale (`1000.0 / units_per_meter`).
pub fn validate_custom_units_per_meter(units_per_meter: f64) -> Option<f64> {
    validate_custom_units_per_meter_checked(units_per_meter).ok()
}

/// Validate and normalize a custom unit display name.
///
/// Trims leading/trailing Unicode whitespace, rejects empty names, control
/// characters, and UTF-8 lengths exceeding `MAX_CUSTOM_UNIT_NAME_BYTES`.
pub fn validate_custom_unit_name(raw: &str) -> Result<String, CustomUnitNameError> {
    let trimmed = raw.trim_matches(is_space);
    if trimmed.is_empty() {
        return Err(CustomUnitNameError::Empty);
    }
    if trimmed.len() > MAX_CUSTOM_UNIT_NAME_BYTES {
        return Err(CustomUnitNameError::TooLong);
    }
    if trimmed.chars().any(char::is_control) {
        return Err(CustomUnitNameError::ControlChar);
    }
    Ok(trimmed.to_string())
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

/// Compute the canonical comparison key for a hierarchical layer full path
/// (`Parent::Child`), normalizing each `"::"`-delimited segment.
pub fn canonical_layer_path_key(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for (idx, segment) in path.split("::").enumerate() {
        if idx > 0 {
            out.push_str("::");
        }
        out.push_str(&canonical_layer_state_key(segment));
    }
    out
}

/// Map imported layer entries `(source_paths[i], source_names[i])` to target
/// document layer indices `(target_paths[j], target_names[j])`.
///
/// OURS:
/// 1. Try exact canonical full-path match first (`Parent::Child`, case-insensitive,
///    segment-trimmed). If multiple target layers share that full path, refuse with
///    `Err(LayerRemapError::AmbiguousTarget(i))`.
/// 2. If no full-path match exists, fall back to canonical leaf-name match. If
///    multiple target layers share that leaf name, refuse with
///    `Err(LayerRemapError::AmbiguousTarget(i))`.
/// 3. If two source entries in the same state resolve to the same target layer,
///    refuse with `Err(LayerRemapError::AmbiguousSource(i))`.
/// 4. If no target layer matches, record `LAYER_UNMAPPED` (`u32::MAX`).
pub fn remap_layer_state_targets(
    target_paths: &[&str],
    target_names: &[&str],
    source_paths: &[&str],
    source_names: &[&str],
) -> Result<Vec<u32>, LayerRemapError> {
    if target_paths.len() != target_names.len()
        || source_paths.len() != source_names.len()
        || target_paths.len() > MAX_LAYER_STATES
        || source_paths.len() > MAX_LAYER_STATES
    {
        return Err(LayerRemapError::Malformed);
    }

    let mut by_path: HashMap<String, Vec<u32>> = HashMap::with_capacity(target_paths.len());
    let mut by_name: HashMap<String, Vec<u32>> = HashMap::with_capacity(target_names.len());
    for (idx, (&path, &name)) in target_paths.iter().zip(target_names.iter()).enumerate() {
        let idx_u32 = idx as u32;
        let path_key = canonical_layer_path_key(path);
        if !path_key.is_empty() {
            by_path.entry(path_key).or_default().push(idx_u32);
        }
        let name_key = canonical_layer_state_key(name);
        if !name_key.is_empty() {
            by_name.entry(name_key).or_default().push(idx_u32);
        }
    }

    let mut claimed_targets = HashSet::with_capacity(source_paths.len());
    let mut mapped = Vec::with_capacity(source_paths.len());
    for (src_idx, (&src_path, &src_name)) in
        source_paths.iter().zip(source_names.iter()).enumerate()
    {
        let path_key = canonical_layer_path_key(src_path);
        let matched = if !path_key.is_empty() {
            if let Some(matches) = by_path.get(&path_key) {
                if matches.len() == 1 {
                    Some(matches[0])
                } else {
                    return Err(LayerRemapError::AmbiguousTarget(src_idx));
                }
            } else {
                let name_key = canonical_layer_state_key(src_name);
                if !name_key.is_empty() {
                    if let Some(matches) = by_name.get(&name_key) {
                        if matches.len() == 1 {
                            Some(matches[0])
                        } else {
                            return Err(LayerRemapError::AmbiguousTarget(src_idx));
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        } else {
            let name_key = canonical_layer_state_key(src_name);
            if !name_key.is_empty() {
                if let Some(matches) = by_name.get(&name_key) {
                    if matches.len() == 1 {
                        Some(matches[0])
                    } else {
                        return Err(LayerRemapError::AmbiguousTarget(src_idx));
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some(target_idx) = matched {
            if !claimed_targets.insert(target_idx) {
                return Err(LayerRemapError::AmbiguousSource(src_idx));
            }
            mapped.push(target_idx);
        } else {
            mapped.push(LAYER_UNMAPPED);
        }
    }
    Ok(mapped)
}

/// Derive hierarchical `Parent::Child` full paths for `(id, parent_id, name)` entries.
///
/// Cycle-safe: stops walking if a cycle is encountered or a parent ID is empty,
/// the zero UUID, or absent from the table.
pub fn derive_layer_full_paths(
    entries: &[(&str, &str, &str)],
) -> Result<Vec<String>, LayerRemapError> {
    if entries.len() > MAX_LAYER_STATES {
        return Err(LayerRemapError::Malformed);
    }
    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(entries.len());
    for (idx, &(id, _, _)) in entries.iter().enumerate() {
        if !id.is_empty() {
            by_id.entry(id).or_insert(idx);
        }
    }
    let mut paths = Vec::with_capacity(entries.len());
    let mut seen = HashSet::new();
    let mut segments = Vec::new();
    for start_idx in 0..entries.len() {
        seen.clear();
        segments.clear();
        let mut cur = start_idx;
        loop {
            if !seen.insert(cur) {
                break;
            }
            let (_, parent_id, name) = entries[cur];
            segments.push(name);
            if parent_id.is_empty() || parent_id == ZERO_UUID {
                break;
            }
            let Some(&parent_idx) = by_id.get(parent_id) else {
                break;
            };
            cur = parent_idx;
        }
        segments.reverse();
        paths.push(segments.join("::"));
    }
    Ok(paths)
}

/// Derive full paths for target and source `(id, parent_id, name)` layer tables and
/// remap saved layer-state records `(record_ids[i], record_names[i])` to target
/// document layer indices.
pub fn remap_layer_state_hierarchy(
    target_layers: &[(&str, &str, &str)],
    source_layers: &[(&str, &str, &str)],
    record_ids: &[&str],
    record_names: &[&str],
) -> Result<Vec<u32>, LayerRemapError> {
    if record_ids.len() != record_names.len()
        || target_layers.len() > MAX_LAYER_STATES
        || source_layers.len() > MAX_LAYER_STATES
        || record_ids.len() > MAX_LAYER_STATES
    {
        return Err(LayerRemapError::Malformed);
    }
    let target_paths = derive_layer_full_paths(target_layers)?;
    let target_path_refs: Vec<&str> = target_paths.iter().map(String::as_str).collect();
    let target_names: Vec<&str> = target_layers.iter().map(|&(_, _, name)| name).collect();

    let source_paths = derive_layer_full_paths(source_layers)?;
    let mut source_path_by_id: HashMap<&str, &str> = HashMap::with_capacity(source_layers.len());
    for (&(id, _, _), path) in source_layers.iter().zip(source_paths.iter()) {
        if !id.is_empty() {
            source_path_by_id.entry(id).or_insert(path.as_str());
        }
    }

    let record_paths: Vec<&str> = record_ids
        .iter()
        .zip(record_names.iter())
        .map(|(&rec_id, &rec_name)| source_path_by_id.get(rec_id).copied().unwrap_or(rec_name))
        .collect();

    remap_layer_state_targets(
        &target_path_refs,
        &target_names,
        &record_paths,
        record_names,
    )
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

fn read_str_field<'a>(bytes: &'a [u8], offset: &mut usize) -> Option<&'a str> {
    let header_end = offset.checked_add(4)?;
    if header_end > bytes.len() {
        return None;
    }
    let len = u32::from_le_bytes(bytes[*offset..header_end].try_into().ok()?) as usize;
    if len > MAX_STATE_NAME_BYTES {
        return None;
    }
    let payload_end = header_end.checked_add(len)?;
    if payload_end > bytes.len() {
        return None;
    }
    let text = std::str::from_utf8(&bytes[header_end..payload_end]).ok()?;
    *offset = payload_end;
    Some(text)
}

fn decode_layer_hierarchy_blob(bytes: &[u8]) -> Option<Vec<(&str, &str, &str)>> {
    if bytes.len() < 4 {
        return None;
    }
    let count = u32::from_le_bytes(bytes[..4].try_into().ok()?) as usize;
    if count > MAX_LAYER_STATES {
        return None;
    }
    let mut offset = 4usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let id = read_str_field(bytes, &mut offset)?;
        let parent_id = read_str_field(bytes, &mut offset)?;
        let name = read_str_field(bytes, &mut offset)?;
        entries.push((id, parent_id, name));
    }
    if offset != bytes.len() {
        return None;
    }
    Some(entries)
}

/// Validate a custom unit scale (metres per custom unit) and write its
/// millimetre factor (`meters_per_custom * 1000.0`) to `out_mm`.
///
/// Returns `0` on success, `2` if `meters_per_custom` is non-positive or
/// non-finite, `5` (`ERR_OUT_OF_RANGE`) if finite and positive but outside
/// `[MIN_CUSTOM_UNIT_SCALE_M, MAX_CUSTOM_UNIT_SCALE_M]` (`[1e-9, 1e9]`), and
/// `-1` on invalid/null/misaligned output pointer. On non-zero return codes
/// `out_mm` is never written.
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
    let scale_mm = match validate_custom_unit_scale_checked(meters_per_custom) {
        Ok(mm) => mm,
        Err(CustomUnitScaleError::NonFiniteOrNonPositive) => return ERR_REJECTED,
        Err(CustomUnitScaleError::OutOfRange) => return ERR_OUT_OF_RANGE,
    };
    unsafe {
        ptr::write(out_mm, scale_mm);
    }
    OK
}

/// Validate a custom unit scale (units per metre) and write its millimetre
/// factor (`1000.0 / units_per_meter`) to `out_mm`.
///
/// Returns `0` on success, `2` if `units_per_meter` is non-positive or
/// non-finite, `5` (`ERR_OUT_OF_RANGE`) if finite and positive but outside
/// `[MIN_CUSTOM_UNITS_PER_METER, MAX_CUSTOM_UNITS_PER_METER]` (`[1e-9, 1e9]`),
/// and `-1` on invalid/null/misaligned output pointer. On non-zero return codes
/// `out_mm` is never written.
///
/// # Safety
/// `out_mm` must point to one writable, properly aligned `f64` slot (may be
/// uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_validate_custom_units_per_meter_v1(
    units_per_meter: f64,
    out_mm: *mut f64,
) -> i32 {
    if out_mm.is_null() || !raw_span_is_valid(out_mm.cast_const(), 1) {
        return ERR_INVALID;
    }
    let scale_mm = match validate_custom_units_per_meter_checked(units_per_meter) {
        Ok(mm) => mm,
        Err(CustomUnitScaleError::NonFiniteOrNonPositive) => return ERR_REJECTED,
        Err(CustomUnitScaleError::OutOfRange) => return ERR_OUT_OF_RANGE,
    };
    unsafe {
        ptr::write(out_mm, scale_mm);
    }
    OK
}

/// Validate and normalize a custom unit display name across a C ABI boundary.
///
/// Returns:
/// - `0` (`OK`): normalized UTF-8 name written to `out_ptr[..*out_len]`.
/// - `1` (`ERR_SHORT`): `out_cap < required`; `*out_len` receives `required` and
///   `out_ptr` is untouched.
/// - `2` (`ERR_REJECTED`): trimmed name is empty; outputs untouched.
/// - `3` (`ERR_INVALID_INCOMING`): name contains a control character; outputs untouched.
/// - `5` (`ERR_OUT_OF_RANGE`): trimmed name exceeds `MAX_CUSTOM_UNIT_NAME_BYTES`; outputs untouched.
/// - `-1` (`ERR_INVALID`): null/misaligned span, overlapping buffers, oversized input, or invalid UTF-8.
///
/// # Safety
/// Input must span `raw_len` readable bytes; `out_ptr` must span `out_cap` writable bytes
/// (may be uninitialized) when `out_cap > 0`; `out_len` must point to one writable `usize`
/// (may be uninitialized). Output buffers must not overlap inputs or each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_validate_custom_unit_name_v1(
    raw_ptr: *const u8,
    raw_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if raw_len > MAX_STATE_NAME_BYTES {
        return ERR_INVALID;
    }
    if raw_len > 0 && (raw_ptr.is_null() || !raw_span_is_valid(raw_ptr, raw_len)) {
        return ERR_INVALID;
    }
    if out_cap > 0 && (out_ptr.is_null() || !raw_span_is_valid(out_ptr.cast_const(), out_cap)) {
        return ERR_INVALID;
    }
    if ranges_overlap(raw_ptr, raw_len, out_ptr.cast_const(), out_cap)
        || ranges_overlap(raw_ptr, raw_len, out_len.cast_const(), 1)
        || ranges_overlap(out_ptr.cast_const(), out_cap, out_len.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let bytes = if raw_len == 0 {
        &[][..]
    } else {
        let Some(slice) = (unsafe { checked_slice(raw_ptr, raw_len) }) else {
            return ERR_INVALID;
        };
        slice
    };
    let Ok(name_text) = std::str::from_utf8(bytes) else {
        return ERR_INVALID;
    };
    let normalized = match validate_custom_unit_name(name_text) {
        Ok(val) => val,
        Err(CustomUnitNameError::Empty) => return ERR_REJECTED,
        Err(CustomUnitNameError::ControlChar) => return ERR_INVALID_INCOMING,
        Err(CustomUnitNameError::TooLong) => return ERR_OUT_OF_RANGE,
    };
    let out_bytes = normalized.as_bytes();
    let required = out_bytes.len();
    if out_cap < required {
        unsafe {
            ptr::write(out_len, required);
        }
        return ERR_SHORT;
    }
    unsafe {
        if required > 0 {
            ptr::copy_nonoverlapping(out_bytes.as_ptr(), out_ptr, required);
        }
        ptr::write(out_len, required);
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

/// Remap imported layer-state entries to target document layer indices across
/// a C ABI boundary into caller-owned buffers.
///
/// Blob format: little-endian `u32 count`, followed by `count` entries of
/// `(u32 byte_len, UTF-8 bytes)`.
///
/// Returns:
/// - `0`: success; `*out_len` holds `source_count` and `out_indices[..*out_len]`
///   holds each matched target index or `LAYER_UNMAPPED` (`u32::MAX`).
/// - `1`: `out_cap < source_count`; `*out_len` receives `source_count` and
///   `out_indices` is untouched.
/// - `6` (`ERR_AMBIGUOUS_TARGET`): a source entry matched multiple target layers;
///   `*out_len` receives the offending `source_index` and `out_indices` is untouched.
/// - `7` (`ERR_AMBIGUOUS_SOURCE`): multiple source entries mapped to the same target
///   layer; `*out_len` receives the offending `source_index` and `out_indices` is untouched.
/// - `-1`: malformed blob, count mismatch, invalid UTF-8, exceeded cap, null/misaligned
///   span, or overlapping buffers; outputs are untouched.
///
/// # Safety
/// Input spans must reference readable bytes; `out_indices` must reference `out_cap`
/// writable, properly aligned `u32` slots (may be uninitialized); `out_len` must
/// reference one writable, properly aligned `usize` slot (may be uninitialized).
/// All spans must be disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_remap_layer_state_targets_v1(
    target_paths_blob: *const u8,
    target_paths_len: usize,
    target_names_blob: *const u8,
    target_names_len: usize,
    source_paths_blob: *const u8,
    source_paths_len: usize,
    source_names_blob: *const u8,
    source_names_len: usize,
    out_indices: *mut u32,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if target_paths_len > MAX_STATE_BLOB_BYTES
        || target_names_len > MAX_STATE_BLOB_BYTES
        || source_paths_len > MAX_STATE_BLOB_BYTES
        || source_names_len > MAX_STATE_BLOB_BYTES
        || out_cap > MAX_LAYER_STATES
    {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_indices.cast_const(), out_cap) {
        return ERR_INVALID;
    }
    let inputs = [
        (target_paths_blob, target_paths_len),
        (target_names_blob, target_names_len),
        (source_paths_blob, source_paths_len),
        (source_names_blob, source_names_len),
    ];
    for (in_ptr, in_len) in inputs {
        if ranges_overlap(in_ptr, in_len, out_indices.cast_const(), out_cap)
            || ranges_overlap(in_ptr, in_len, out_len.cast_const(), 1)
        {
            return ERR_INVALID;
        }
    }
    if ranges_overlap(out_indices.cast_const(), out_cap, out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(tp_bytes) = (unsafe { checked_slice(target_paths_blob, target_paths_len) }) else {
        return ERR_INVALID;
    };
    let Some(tn_bytes) = (unsafe { checked_slice(target_names_blob, target_names_len) }) else {
        return ERR_INVALID;
    };
    let Some(sp_bytes) = (unsafe { checked_slice(source_paths_blob, source_paths_len) }) else {
        return ERR_INVALID;
    };
    let Some(sn_bytes) = (unsafe { checked_slice(source_names_blob, source_names_len) }) else {
        return ERR_INVALID;
    };
    let Some(target_paths) = decode_name_blob(tp_bytes) else {
        return ERR_INVALID;
    };
    let Some(target_names) = decode_name_blob(tn_bytes) else {
        return ERR_INVALID;
    };
    let Some(source_paths) = decode_name_blob(sp_bytes) else {
        return ERR_INVALID;
    };
    let Some(source_names) = decode_name_blob(sn_bytes) else {
        return ERR_INVALID;
    };

    let mapped =
        match remap_layer_state_targets(&target_paths, &target_names, &source_paths, &source_names)
        {
            Ok(m) => m,
            Err(LayerRemapError::AmbiguousTarget(src_idx)) => {
                unsafe {
                    ptr::write(out_len, src_idx);
                }
                return ERR_AMBIGUOUS_TARGET;
            }
            Err(LayerRemapError::AmbiguousSource(src_idx)) => {
                unsafe {
                    ptr::write(out_len, src_idx);
                }
                return ERR_AMBIGUOUS_SOURCE;
            }
            Err(LayerRemapError::Malformed) => return ERR_INVALID,
        };

    let needed = mapped.len();
    unsafe {
        ptr::write(out_len, needed);
    }
    if out_cap < needed {
        return ERR_SHORT;
    }
    if needed > 0 {
        unsafe {
            ptr::copy_nonoverlapping(mapped.as_ptr(), out_indices, needed);
        }
    }
    OK
}

/// Derive full layer paths in Rust from `(id, parent_id, name)` hierarchy blobs and
/// remap saved layer-state records to target document layer indices across a C ABI
/// boundary into caller-owned buffers.
///
/// Hierarchy blob format: little-endian `u32 count`, followed by `count` triples of
/// `(u32 id_len, UTF-8 id, u32 parent_id_len, UTF-8 parent_id, u32 name_len, UTF-8 name)`.
/// Record ID/name blob format: `u32 count`, followed by `count` `(u32 byte_len, UTF-8 bytes)`.
///
/// Return codes match [`narwhal_pure_core_remap_layer_state_targets_v1`].
///
/// # Safety
/// Input spans must reference readable bytes; `out_indices` must reference `out_cap`
/// writable, properly aligned `u32` slots (may be uninitialized); `out_len` must
/// reference one writable, properly aligned `usize` slot (may be uninitialized).
/// All spans must be disjoint.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_remap_layer_state_hierarchy_v1(
    target_layers_blob: *const u8,
    target_layers_len: usize,
    source_layers_blob: *const u8,
    source_layers_len: usize,
    record_ids_blob: *const u8,
    record_ids_len: usize,
    record_names_blob: *const u8,
    record_names_len: usize,
    out_indices: *mut u32,
    out_cap: usize,
    out_len: *mut usize,
) -> i32 {
    if target_layers_len > MAX_STATE_BLOB_BYTES
        || source_layers_len > MAX_STATE_BLOB_BYTES
        || record_ids_len > MAX_STATE_BLOB_BYTES
        || record_names_len > MAX_STATE_BLOB_BYTES
        || out_cap > MAX_LAYER_STATES
    {
        return ERR_INVALID;
    }
    if out_len.is_null() || !raw_span_is_valid(out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    if !raw_span_is_valid(out_indices.cast_const(), out_cap) {
        return ERR_INVALID;
    }
    let inputs = [
        (target_layers_blob, target_layers_len),
        (source_layers_blob, source_layers_len),
        (record_ids_blob, record_ids_len),
        (record_names_blob, record_names_len),
    ];
    for (in_ptr, in_len) in inputs {
        if ranges_overlap(in_ptr, in_len, out_indices.cast_const(), out_cap)
            || ranges_overlap(in_ptr, in_len, out_len.cast_const(), 1)
        {
            return ERR_INVALID;
        }
    }
    if ranges_overlap(out_indices.cast_const(), out_cap, out_len.cast_const(), 1) {
        return ERR_INVALID;
    }
    let Some(tl_bytes) = (unsafe { checked_slice(target_layers_blob, target_layers_len) }) else {
        return ERR_INVALID;
    };
    let Some(sl_bytes) = (unsafe { checked_slice(source_layers_blob, source_layers_len) }) else {
        return ERR_INVALID;
    };
    let Some(ri_bytes) = (unsafe { checked_slice(record_ids_blob, record_ids_len) }) else {
        return ERR_INVALID;
    };
    let Some(rn_bytes) = (unsafe { checked_slice(record_names_blob, record_names_len) }) else {
        return ERR_INVALID;
    };
    let Some(target_layers) = decode_layer_hierarchy_blob(tl_bytes) else {
        return ERR_INVALID;
    };
    let Some(source_layers) = decode_layer_hierarchy_blob(sl_bytes) else {
        return ERR_INVALID;
    };
    let Some(record_ids) = decode_name_blob(ri_bytes) else {
        return ERR_INVALID;
    };
    let Some(record_names) = decode_name_blob(rn_bytes) else {
        return ERR_INVALID;
    };

    let mapped = match remap_layer_state_hierarchy(
        &target_layers,
        &source_layers,
        &record_ids,
        &record_names,
    ) {
        Ok(m) => m,
        Err(LayerRemapError::AmbiguousTarget(src_idx)) => {
            unsafe {
                ptr::write(out_len, src_idx);
            }
            return ERR_AMBIGUOUS_TARGET;
        }
        Err(LayerRemapError::AmbiguousSource(src_idx)) => {
            unsafe {
                ptr::write(out_len, src_idx);
            }
            return ERR_AMBIGUOUS_SOURCE;
        }
        Err(LayerRemapError::Malformed) => return ERR_INVALID,
    };

    let needed = mapped.len();
    unsafe {
        ptr::write(out_len, needed);
    }
    if out_cap < needed {
        return ERR_SHORT;
    }
    if needed > 0 {
        unsafe {
            ptr::copy_nonoverlapping(mapped.as_ptr(), out_indices, needed);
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
        // Exact boundary values within [1e-9, 1e9] are accepted.
        let min_mm = validate_custom_unit_scale_checked(MIN_CUSTOM_UNIT_SCALE_M).unwrap();
        assert!((min_mm - 1e-6).abs() < 1e-18);
        assert_eq!(
            validate_custom_unit_scale_checked(MAX_CUSTOM_UNIT_SCALE_M),
            Ok(1e12)
        );
        // Non-finite and non-positive values are refused as NonFiniteOrNonPositive.
        for bad in [0.0, -0.0, -2.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                validate_custom_unit_scale_checked(bad),
                Err(CustomUnitScaleError::NonFiniteOrNonPositive)
            );
            assert_eq!(validate_custom_unit_scale(bad), None);
        }
        // Finite positive values outside [1e-9, 1e9] (including 1e300 / 1e308 overflow risks)
        // are refused explicitly as OutOfRange.
        for out_of_range in [
            MIN_CUSTOM_UNIT_SCALE_M * 0.5,
            1e-10,
            1e-300,
            MAX_CUSTOM_UNIT_SCALE_M * 1.0001,
            1e10,
            1e300,
            1e308,
        ] {
            assert_eq!(
                validate_custom_unit_scale_checked(out_of_range),
                Err(CustomUnitScaleError::OutOfRange)
            );
            assert_eq!(validate_custom_unit_scale(out_of_range), None);
        }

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
        for bad in [0.0, -0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let rc_bad =
                unsafe { narwhal_pure_core_validate_custom_unit_scale_v1(bad, &mut sentinel) };
            assert_eq!(rc_bad, ERR_REJECTED);
            assert_eq!(sentinel, -99.5);
        }
        for out_of_range in [1e-10, 1e10, 1e300, 1e308] {
            let rc_oor = unsafe {
                narwhal_pure_core_validate_custom_unit_scale_v1(out_of_range, &mut sentinel)
            };
            assert_eq!(rc_oor, ERR_OUT_OF_RANGE);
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
    fn custom_units_per_meter_furlongs_and_refusals() {
        // Issue #484 acceptance: furlongs at 0.004970969538 units per meter.
        // 1 furlong = 201.168 m exactly (201168 mm), so 201.168 m must convert
        // to 1.0 furlong within 1e-9, and scaling a box keeps its physical size.
        let furlongs_per_meter = 0.004970969538_f64;
        let furlong_mm = validate_custom_units_per_meter_checked(furlongs_per_meter).unwrap();
        let m_to_furlong = custom_unit_conversion_factor(1000.0, furlong_mm).unwrap();
        let line_len_furlongs = 201.168 * m_to_furlong;
        assert!(
            (line_len_furlongs - 1.0).abs() < 1e-9,
            "201.168 m line expected 1.0 furlong within 1e-9, got {line_len_furlongs}"
        );
        let mm_to_furlong = custom_unit_conversion_factor(1.0, furlong_mm).unwrap();
        let line_from_mm = 201_168.0 * mm_to_furlong;
        assert!(
            (line_from_mm - 1.0).abs() < 1e-9,
            "201168 mm line expected 1.0 furlong within 1e-9, got {line_from_mm}"
        );
        // Box 10 m x 20 m x 30 m scaled to furlongs and back to meters keeps world size.
        let furlong_to_m = custom_unit_conversion_factor(furlong_mm, 1000.0).unwrap();
        for dim_m in [10.0_f64, 20.0, 30.0] {
            let scaled = dim_m * m_to_furlong;
            let world_m = scaled * furlong_to_m;
            assert!((world_m - dim_m).abs() < 1e-12);
        }

        // Exact boundary values within [1e-9, 1e9] units/m are accepted.
        let min_mm = validate_custom_units_per_meter_checked(MIN_CUSTOM_UNITS_PER_METER).unwrap();
        assert!((min_mm - 1e12).abs() < 1e-3);
        let max_mm = validate_custom_units_per_meter_checked(MAX_CUSTOM_UNITS_PER_METER).unwrap();
        assert!((max_mm - 1e-6).abs() < 1e-18);

        // Non-finite and non-positive values are refused.
        for bad in [0.0, -0.0, -2.5, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                validate_custom_units_per_meter_checked(bad),
                Err(CustomUnitScaleError::NonFiniteOrNonPositive)
            );
            assert_eq!(validate_custom_units_per_meter(bad), None);
        }
        // Out-of-range positive finite values are refused.
        for out_of_range in [
            MIN_CUSTOM_UNITS_PER_METER * 0.5,
            1e-10,
            1e-300,
            MAX_CUSTOM_UNITS_PER_METER * 1.0001,
            1e10,
            1e300,
            1e308,
        ] {
            assert_eq!(
                validate_custom_units_per_meter_checked(out_of_range),
                Err(CustomUnitScaleError::OutOfRange)
            );
            assert_eq!(validate_custom_units_per_meter(out_of_range), None);
        }
    }

    #[test]
    fn custom_unit_name_validation_and_ffi_maybe_uninit() {
        assert_eq!(validate_custom_unit_name("furlongs"), Ok("furlongs".into()));
        assert_eq!(
            validate_custom_unit_name("  furlongs \u{00a0}"),
            Ok("furlongs".into())
        );
        assert_eq!(
            validate_custom_unit_name("ångströms"),
            Ok("ångströms".into())
        );
        assert_eq!(
            validate_custom_unit_name(""),
            Err(CustomUnitNameError::Empty)
        );
        assert_eq!(
            validate_custom_unit_name("   \t "),
            Err(CustomUnitNameError::Empty)
        );
        assert_eq!(
            validate_custom_unit_name("fur\nlongs"),
            Err(CustomUnitNameError::ControlChar)
        );
        assert_eq!(
            validate_custom_unit_name("fur\0longs"),
            Err(CustomUnitNameError::ControlChar)
        );
        let exact_max = "a".repeat(MAX_CUSTOM_UNIT_NAME_BYTES);
        assert_eq!(validate_custom_unit_name(&exact_max), Ok(exact_max));
        let too_long = "a".repeat(MAX_CUSTOM_UNIT_NAME_BYTES + 1);
        assert_eq!(
            validate_custom_unit_name(&too_long),
            Err(CustomUnitNameError::TooLong)
        );

        // FFI: validate_custom_units_per_meter_v1 with MaybeUninit & refusals
        let mut out_mm = MaybeUninit::<f64>::uninit();
        let rc = unsafe {
            narwhal_pure_core_validate_custom_units_per_meter_v1(
                0.004970969538,
                out_mm.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        let mm = unsafe { out_mm.assume_init() };
        assert!((mm - (1000.0 / 0.004970969538)).abs() < 1e-9);

        let mut sentinel: f64 = -42.25;
        for bad in [0.0, -0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let rc_bad =
                unsafe { narwhal_pure_core_validate_custom_units_per_meter_v1(bad, &mut sentinel) };
            assert_eq!(rc_bad, ERR_REJECTED);
            assert_eq!(sentinel, -42.25);
        }
        assert_eq!(
            unsafe { narwhal_pure_core_validate_custom_units_per_meter_v1(1e10, &mut sentinel) },
            ERR_OUT_OF_RANGE
        );
        assert_eq!(sentinel, -42.25);
        assert_eq!(
            unsafe { narwhal_pure_core_validate_custom_units_per_meter_v1(1.0, ptr::null_mut()) },
            ERR_INVALID
        );

        // FFI: validate_custom_unit_name_v1 two-pass MaybeUninit (ERR_SHORT -> OK)
        let raw = b"  furlongs  ";
        let mut out_len = MaybeUninit::<usize>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_validate_custom_unit_name_v1(
                raw.as_ptr(),
                raw.len(),
                ptr::null_mut(),
                0,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        let needed = unsafe { out_len.assume_init() };
        assert_eq!(needed, b"furlongs".len());

        let mut out_buf = [MaybeUninit::<u8>::uninit(); 16];
        let mut out_len2 = MaybeUninit::<usize>::uninit();
        let rc_ok = unsafe {
            narwhal_pure_core_validate_custom_unit_name_v1(
                raw.as_ptr(),
                raw.len(),
                out_buf.as_mut_ptr().cast::<u8>(),
                out_buf.len(),
                out_len2.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        let written = unsafe { out_len2.assume_init() };
        assert_eq!(written, b"furlongs".len());
        let got: Vec<u8> = out_buf[..written]
            .iter()
            .map(|b| unsafe { b.assume_init() })
            .collect();
        assert_eq!(got, b"furlongs");

        // Error paths leave outputs untouched
        let mut guard_buf = [0xA5u8; 8];
        let mut guard_len: usize = 999;
        assert_eq!(
            unsafe {
                narwhal_pure_core_validate_custom_unit_name_v1(
                    b"   ".as_ptr(),
                    3,
                    guard_buf.as_mut_ptr(),
                    guard_buf.len(),
                    &mut guard_len,
                )
            },
            ERR_REJECTED
        );
        assert_eq!(guard_buf, [0xA5u8; 8]);
        assert_eq!(guard_len, 999);

        // Overlapping input and output buffers are refused with ERR_INVALID
        let mut overlap = *b"furlongs";
        assert_eq!(
            unsafe {
                narwhal_pure_core_validate_custom_unit_name_v1(
                    overlap.as_ptr(),
                    overlap.len(),
                    overlap.as_mut_ptr(),
                    overlap.len(),
                    &mut guard_len,
                )
            },
            ERR_INVALID
        );
        assert_eq!(guard_len, 999);

        // Invalid UTF-8 is refused with ERR_INVALID
        let bad_utf8 = [0xFFu8, 0xFE];
        assert_eq!(
            unsafe {
                narwhal_pure_core_validate_custom_unit_name_v1(
                    bad_utf8.as_ptr(),
                    bad_utf8.len(),
                    guard_buf.as_mut_ptr(),
                    guard_buf.len(),
                    &mut guard_len,
                )
            },
            ERR_INVALID
        );
        assert_eq!(guard_buf, [0xA5u8; 8]);
        assert_eq!(guard_len, 999);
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

    #[test]
    fn layer_state_remap_full_path_leaf_and_ambiguity_policy() {
        let target_paths = ["Default", "Arch::Walls", "Struct::Walls", "Doors"];
        let target_names = ["Default", "Walls", "Walls", "Doors"];

        // Exact full-path disambiguates duplicate leaf names; unique leaf falls back; missing stays unmapped.
        let mapped = remap_layer_state_targets(
            &target_paths,
            &target_names,
            &["default", " arch :: walls ", "Other::Doors", "Missing"],
            &["default", "walls", "Doors", "Missing"],
        )
        .unwrap();
        assert_eq!(mapped, vec![0, 1, 3, LAYER_UNMAPPED]);

        // Leaf-name fallback when multiple target layers share "Walls" without a full-path match refuses by index.
        assert_eq!(
            remap_layer_state_targets(
                &target_paths,
                &target_names,
                &["Default", "MEP::Walls"],
                &["Default", "Walls"],
            ),
            Err(LayerRemapError::AmbiguousTarget(1))
        );

        // Two source entries resolving to the same target layer refuse by index.
        assert_eq!(
            remap_layer_state_targets(
                &["Default", "Doors"],
                &["Default", "Doors"],
                &["A::Doors", "B::Doors"],
                &["Doors", "Doors"],
            ),
            Err(LayerRemapError::AmbiguousSource(1))
        );
    }

    #[test]
    fn layer_state_remap_ffi_maybe_uninit_and_errors() {
        let tp = pack_names(&["Default", "Arch::Walls", "Struct::Walls"]);
        let tn = pack_names(&["Default", "Walls", "Walls"]);
        let sp = pack_names(&["Arch::Walls", "Missing"]);
        let sn = pack_names(&["Walls", "Missing"]);

        let mut out_len = MaybeUninit::<usize>::uninit();
        let rc_q = unsafe {
            narwhal_pure_core_remap_layer_state_targets_v1(
                tp.as_ptr(),
                tp.len(),
                tn.as_ptr(),
                tn.len(),
                sp.as_ptr(),
                sp.len(),
                sn.as_ptr(),
                sn.len(),
                ptr::null_mut(),
                0,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_q, ERR_SHORT);
        assert_eq!(unsafe { out_len.assume_init() }, 2);

        let mut out_buf = [MaybeUninit::<u32>::uninit(); 3];
        let mut out_len2 = MaybeUninit::<usize>::uninit();
        let rc_ok = unsafe {
            narwhal_pure_core_remap_layer_state_targets_v1(
                tp.as_ptr(),
                tp.len(),
                tn.as_ptr(),
                tn.len(),
                sp.as_ptr(),
                sp.len(),
                sn.as_ptr(),
                sn.len(),
                out_buf.as_mut_ptr().cast::<u32>(),
                out_buf.len(),
                out_len2.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        assert_eq!(unsafe { out_len2.assume_init() }, 2);
        assert_eq!(unsafe { out_buf[0].assume_init() }, 1);
        assert_eq!(unsafe { out_buf[1].assume_init() }, LAYER_UNMAPPED);

        // Ambiguous target writes offending source index to out_len and leaves out_indices untouched.
        let amb_p = pack_names(&["Default", "Walls"]);
        let amb_n = pack_names(&["Default", "Walls"]);
        let mut sentinel_buf = [0xCAFE_BABEu32; 2];
        let mut err_idx = 99usize;
        let rc_amb = unsafe {
            narwhal_pure_core_remap_layer_state_targets_v1(
                tp.as_ptr(),
                tp.len(),
                tn.as_ptr(),
                tn.len(),
                amb_p.as_ptr(),
                amb_p.len(),
                amb_n.as_ptr(),
                amb_n.len(),
                sentinel_buf.as_mut_ptr(),
                sentinel_buf.len(),
                &mut err_idx,
            )
        };
        assert_eq!(rc_amb, ERR_AMBIGUOUS_TARGET);
        assert_eq!(err_idx, 1);
        assert_eq!(sentinel_buf, [0xCAFE_BABEu32; 2]);
    }

    fn pack_hierarchy(entries: &[(&str, &str, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for &(id, parent_id, name) in entries {
            for field in [id, parent_id, name] {
                out.extend_from_slice(&(field.len() as u32).to_le_bytes());
                out.extend_from_slice(field.as_bytes());
            }
        }
        out
    }

    #[test]
    fn derive_full_paths_and_remap_hierarchy_ffi() {
        let target = [
            ("t0", ZERO_UUID, "Default"),
            ("t1", ZERO_UUID, "Arch"),
            ("t2", ZERO_UUID, "Struct"),
            ("t3", "t1", "Walls"),
            ("t4", "t2", "Walls"),
        ];
        assert_eq!(
            derive_layer_full_paths(&target),
            Ok(vec![
                "Default".to_string(),
                "Arch".to_string(),
                "Struct".to_string(),
                "Arch::Walls".to_string(),
                "Struct::Walls".to_string(),
            ])
        );
        // Cycle guard does not infinite-loop.
        let cyclic = [("a", "b", "A"), ("b", "a", "B")];
        assert_eq!(
            derive_layer_full_paths(&cyclic),
            Ok(vec!["B::A".to_string(), "A::B".to_string()])
        );

        let source = [
            ("s0", ZERO_UUID, "Default"),
            ("s1", ZERO_UUID, "Arch"),
            ("s2", "s1", "Walls"),
            ("s3", ZERO_UUID, "Doors"),
        ];
        let tl = pack_hierarchy(&target);
        let sl = pack_hierarchy(&source);
        let ri = pack_names(&["s0", "s2", "s3"]);
        let rn = pack_names(&["Default", "Walls", "Doors"]);
        let mut out = [MaybeUninit::<u32>::uninit(); 3];
        let mut out_len = MaybeUninit::<usize>::uninit();
        let rc = unsafe {
            narwhal_pure_core_remap_layer_state_hierarchy_v1(
                tl.as_ptr(),
                tl.len(),
                sl.as_ptr(),
                sl.len(),
                ri.as_ptr(),
                ri.len(),
                rn.as_ptr(),
                rn.len(),
                out.as_mut_ptr().cast::<u32>(),
                out.len(),
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc, OK);
        assert_eq!(unsafe { out_len.assume_init() }, 3);
        assert_eq!(unsafe { out[0].assume_init() }, 0);
        assert_eq!(unsafe { out[1].assume_init() }, 3);
        assert_eq!(unsafe { out[2].assume_init() }, LAYER_UNMAPPED);

        // Top-level "Walls" without parent is ambiguous against Arch::Walls and Struct::Walls.
        let amb_sl = pack_hierarchy(&[("s0", ZERO_UUID, "Walls")]);
        let amb_ri = pack_names(&["s0"]);
        let amb_rn = pack_names(&["Walls"]);
        let mut sentinel = [0xCAFE_BABEu32; 1];
        let mut err_idx = 77usize;
        let rc_amb = unsafe {
            narwhal_pure_core_remap_layer_state_hierarchy_v1(
                tl.as_ptr(),
                tl.len(),
                amb_sl.as_ptr(),
                amb_sl.len(),
                amb_ri.as_ptr(),
                amb_ri.len(),
                amb_rn.as_ptr(),
                amb_rn.len(),
                sentinel.as_mut_ptr(),
                sentinel.len(),
                &mut err_idx,
            )
        };
        assert_eq!(rc_amb, ERR_AMBIGUOUS_TARGET);
        assert_eq!(err_idx, 0);
        assert_eq!(sentinel, [0xCAFE_BABEu32; 1]);
    }
}
