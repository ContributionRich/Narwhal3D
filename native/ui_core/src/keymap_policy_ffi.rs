//! C ABI 1 for Blender shortcut-competition and keymap claim policy (#366).
//!
//! Exports:
//! - `narwhal_ui_keymap_policy_abi`
//! - `narwhal_ui_keymap_policy_eval_v1`
//! - `narwhal_ui_keymap_policy_tables_v1`
//!
//! Status codes:
//! - 0: OK
//! - 1: invalid descriptor / pointer / alignment / overlap / UTF-8 / flags / bound
//! - 3: output buffer too short (`*out_count` / `*out_len` receives required length)

use crate::keymap_policy::{classify_item, tables_json, ItemDescriptor, MOD_MASK, REASON_NONE};

pub const STATUS_OK: u32 = 0;
pub const STATUS_INVALID: u32 = 1;
pub const STATUS_SHORT: u32 = 3;

pub const MAX_ITEMS: usize = 65_536;
pub const MAX_STRING_BYTES: usize = 4 * 1024 * 1024;

/// Fixed 48-byte C descriptor for one host keymap item. String fields are
/// `(offset, len)` byte spans into the caller's contiguous UTF-8 `strings` buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeymapItemDesc {
    pub keymap_off: u32,
    pub keymap_len: u32,
    pub idname_off: u32,
    pub idname_len: u32,
    pub map_type_off: u32,
    pub map_type_len: u32,
    pub key_type_off: u32,
    pub key_type_len: u32,
    pub value_off: u32,
    pub value_len: u32,
    pub mods: u32,
    pub reserved: u32,
}

/// Fixed 8-byte C output record identifying one item to suppress and its reason code.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeymapSuppressMatch {
    pub index: u32,
    pub reason: u32,
}

const _: () = {
    assert!(std::mem::size_of::<KeymapItemDesc>() == 48);
    assert!(std::mem::align_of::<KeymapItemDesc>() == 4);
    assert!(std::mem::size_of::<KeymapSuppressMatch>() == 8);
    assert!(std::mem::align_of::<KeymapSuppressMatch>() == 4);
};

#[inline]
fn raw_span_is_valid<T>(ptr: *const T, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = len.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() {
        return None;
    }
    let bytes = len.checked_mul(std::mem::size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[inline]
fn extract_utf8(arena: &[u8], off: u32, len: u32) -> Option<&str> {
    let start = off as usize;
    let end = start.checked_add(len as usize)?;
    let slice = arena.get(start..end)?;
    std::str::from_utf8(slice).ok()
}

#[no_mangle]
pub extern "C" fn narwhal_ui_keymap_policy_abi() -> u32 {
    1
}

/// Evaluate shortcut-competition policy over a batch of keymap item descriptors.
///
/// # Safety
/// - `out_count` must be non-null, aligned, and writable for one `usize`.
/// - For nonzero `item_count`, `items` must be aligned and readable for
///   `item_count` initialized `KeymapItemDesc` values.
/// - For nonzero `strings_len`, `strings` must be readable for `strings_len`
///   initialized bytes.
/// - For nonzero `out_capacity`, `out_matches` must be aligned and writable for
///   `out_capacity` `KeymapSuppressMatch` values (may be uninitialized).
/// - Output buffers must not overlap each other or any input buffer.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_keymap_policy_eval_v1(
    items: *const KeymapItemDesc,
    item_count: usize,
    strings: *const u8,
    strings_len: usize,
    out_matches: *mut KeymapSuppressMatch,
    out_capacity: usize,
    out_count: *mut usize,
) -> u32 {
    if item_count > MAX_ITEMS
        || strings_len > MAX_STRING_BYTES
        || out_count.is_null()
        || !raw_span_is_valid(out_count, 1)
        || !raw_span_is_valid(items, item_count)
        || !raw_span_is_valid(strings, strings_len)
        || !raw_span_is_valid(out_matches, out_capacity)
    {
        return STATUS_INVALID;
    }

    // Validate ALL input-vs-output and output-vs-output byte_range overlaps
    // strictly BEFORE any memory reads or writes.
    let (Some(r_items), Some(r_strings), Some(r_matches), Some(r_count)) = (
        byte_range(items, item_count),
        byte_range(strings, strings_len),
        byte_range(out_matches, out_capacity),
        byte_range(out_count, 1),
    ) else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_items, r_matches)
        || ranges_overlap(r_items, r_count)
        || ranges_overlap(r_strings, r_matches)
        || ranges_overlap(r_strings, r_count)
        || ranges_overlap(r_matches, r_count)
    {
        return STATUS_INVALID;
    }

    let item_slice = if item_count == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(items, item_count)
    };
    let string_arena = if strings_len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(strings, strings_len)
    };

    let mut matches = Vec::new();
    for (idx, desc) in item_slice.iter().enumerate() {
        if desc.reserved != 0 || (desc.mods & !MOD_MASK) != 0 {
            return STATUS_INVALID;
        }
        let (Some(keymap_name), Some(idname), Some(map_type), Some(key_type), Some(value)) = (
            extract_utf8(string_arena, desc.keymap_off, desc.keymap_len),
            extract_utf8(string_arena, desc.idname_off, desc.idname_len),
            extract_utf8(string_arena, desc.map_type_off, desc.map_type_len),
            extract_utf8(string_arena, desc.key_type_off, desc.key_type_len),
            extract_utf8(string_arena, desc.value_off, desc.value_len),
        ) else {
            return STATUS_INVALID;
        };
        let reason = classify_item(&ItemDescriptor {
            keymap_name,
            idname,
            map_type,
            key_type,
            value,
            mods: desc.mods,
        });
        if reason != REASON_NONE {
            matches.push(KeymapSuppressMatch {
                index: idx as u32,
                reason,
            });
        }
    }

    std::ptr::write(out_count, matches.len());
    if matches.len() > out_capacity {
        return STATUS_SHORT;
    }
    if !matches.is_empty() {
        std::ptr::copy_nonoverlapping(matches.as_ptr(), out_matches, matches.len());
    }
    STATUS_OK
}

/// Export the Rust-owned application keymap tables as UTF-8 JSON.
///
/// # Safety
/// - `out_len` must be non-null, aligned, and writable for one `usize`.
/// - For nonzero `out_capacity`, `out_json` must be writable for `out_capacity`
///   bytes (may be uninitialized).
/// - `out_json` and `out_len` must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_keymap_policy_tables_v1(
    out_json: *mut u8,
    out_capacity: usize,
    out_len: *mut usize,
) -> u32 {
    if out_len.is_null()
        || !raw_span_is_valid(out_len, 1)
        || !raw_span_is_valid(out_json, out_capacity)
    {
        return STATUS_INVALID;
    }

    let (Some(r_json), Some(r_len)) = (byte_range(out_json, out_capacity), byte_range(out_len, 1))
    else {
        return STATUS_INVALID;
    };
    if ranges_overlap(r_json, r_len) {
        return STATUS_INVALID;
    }

    let bytes = tables_json().as_bytes();
    std::ptr::write(out_len, bytes.len());
    if bytes.len() > out_capacity {
        return STATUS_SHORT;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_json, bytes.len());
    }
    STATUS_OK
}
