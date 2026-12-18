//! Stateless bridges for reviewed metadata ports. Caller-owned buffers only.
use crate::{aci_colors, checked_slice, checked_slice_mut, printwidths, user_text_policy};
const MAX_INPUT: usize = 1024 * 1024;
const MAX_OUTPUT: usize = 64 * 1024 * 1024;

/// Validated RGB -> low byte ACI index, bit8 exact. Zero means refusal.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_rgb_to_aci(r: f64, g: f64, b: f64) -> u32 {
    let values = [r, g, b].map(aci_colors::Value::Float);
    match aci_colors::rgb_to_aci(aci_colors::Rgb::Items(&values)) {
        Ok((index, exact)) => u32::from(index) | (u32::from(exact) << 8),
        Err(_) => 0,
    }
}

/// Light-background display colour of a concrete ACI index: bit 24 set plus 0xRRGGBB, or
/// zero for ByBlock (0), ByLayer (256) and out-of-range indices. Negative = layer off.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_aci_display_rgb(index: i64) -> u32 {
    aci_colors::aci_display_rgb(index).map_or(0, |[r, g, b]| {
        1 << 24 | u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)
    })
}

/// Packed LE report: u32 width count, f64 widths, u32 warning count,
/// then (u32 UTF-8 byte length, bytes) per warning. No writes on short output.
/// Returns 0 on success, 1 for a size query/short buffer, -1 on invalid input.
/// # Safety
/// Spans must be valid caller-owned allocations; output and needed must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_printwidths(
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
    needed: *mut usize,
) -> i32 {
    if length > MAX_INPUT || capacity > MAX_OUTPUT {
        return -1;
    }
    let Some(needed) = (unsafe { checked_slice_mut(needed, 1) }) else {
        return -1;
    };
    let Some(bytes) = (unsafe { checked_slice(input, length) }) else {
        return -1;
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return -1;
    };
    let report = printwidths::widths_from_text(text);
    let size =
        8 + 8 * report.widths.len() + report.warnings.iter().map(|w| 4 + w.len()).sum::<usize>();
    if size > MAX_OUTPUT {
        return -1;
    }
    needed[0] = size;
    if capacity < size {
        return 1;
    }
    let Some(out) = (unsafe { checked_slice_mut(output, capacity) }) else {
        return -1;
    };
    let mut encoded = Vec::with_capacity(size);
    encoded.extend_from_slice(&(report.widths.len() as u32).to_le_bytes());
    for width in report.widths {
        encoded.extend_from_slice(&width.to_le_bytes());
    }
    encoded.extend_from_slice(&(report.warnings.len() as u32).to_le_bytes());
    for warning in report.warnings {
        encoded.extend_from_slice(&(warning.len() as u32).to_le_bytes());
        encoded.extend_from_slice(warning.as_bytes());
    }
    out[..size].copy_from_slice(&encoded);
    0
}

unsafe fn utf8_key<'a>(key: *const u8, length: usize) -> Option<&'a str> {
    if length > MAX_INPUT {
        return None;
    }
    let slice = unsafe { checked_slice(key, length) }?;
    std::str::from_utf8(slice).ok()
}

/// Stable ABI version for the user-text policy exports.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_user_text_policy_abi() -> u32 {
    user_text_policy::USER_TEXT_POLICY_ABI_VERSION
}

/// Classify a UTF-8 user-text key against reserved internal recipe/master/identity namespaces.
/// Returns a `KEY_*` constant on success, or `-1` on invalid pointer/length/UTF-8.
///
/// # Safety
/// For non-zero `length`, `key` must point to `length` readable UTF-8 bytes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_classify_user_text_key(
    key: *const u8,
    length: usize,
) -> i32 {
    let Some(key_str) = (unsafe { utf8_key(key, length) }) else {
        return -1;
    };
    user_text_policy::classify_key(key_str)
}

/// Evaluate `SetUserText` attach policy for a UTF-8 key and caller-supplied state `flags`.
/// Returns a `DECISION_*` code on success, or `-1` on ABI error (invalid pointer/UTF-8/flags).
///
/// # Safety
/// For non-zero `length`, `key` must point to `length` readable UTF-8 bytes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_qualify_object_user_text(
    attach_to: u32,
    flags: u32,
    key: *const u8,
    length: usize,
) -> i32 {
    let Some(key_str) = (unsafe { utf8_key(key, length) }) else {
        return -1;
    };
    match user_text_policy::qualify_write(attach_to, flags, key_str) {
        Ok(decision) => decision,
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colors_keep_ties_exact_flag_and_refusals() {
        assert_eq!(narwhal_pure_core_rgb_to_aci(255.0, 0.0, 0.0), 257);
        assert_eq!(narwhal_pure_core_rgb_to_aci(160.0, 160.0, 160.0), 8);
        assert_eq!(narwhal_pure_core_rgb_to_aci(255.0, 127.5, 0.0), 1);
        assert_eq!(narwhal_pure_core_rgb_to_aci(f64::NAN, 0.0, 0.0), 0);
    }
    #[test]
    fn widths_size_query_short_buffer_and_utf8_are_checked() {
        let input = b"2\n1\n2\nNaN";
        let mut needed = 0;
        let mut buffer = [0x55u8; 128];
        unsafe {
            assert_eq!(
                narwhal_pure_core_printwidths(
                    input.as_ptr(),
                    input.len(),
                    buffer.as_mut_ptr(),
                    2,
                    &mut needed
                ),
                1
            );
            assert!(buffer.iter().all(|v| *v == 0x55));
            assert_eq!(
                narwhal_pure_core_printwidths(
                    input.as_ptr(),
                    input.len(),
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut needed
                ),
                0
            );
            assert_eq!(u32::from_le_bytes(buffer[..4].try_into().unwrap()), 2);
            assert_eq!(f64::from_le_bytes(buffer[4..12].try_into().unwrap()), 1.0);
            assert_eq!(f64::from_le_bytes(buffer[12..20].try_into().unwrap()), 2.0);
            assert_eq!(
                narwhal_pure_core_printwidths(
                    [0xff].as_ptr(),
                    1,
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut needed
                ),
                -1
            );
            assert_eq!(
                narwhal_pure_core_printwidths(
                    std::ptr::null(),
                    1,
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    &mut needed
                ),
                -1
            );
            assert_eq!(
                narwhal_pure_core_printwidths(
                    input.as_ptr(),
                    input.len(),
                    buffer.as_mut_ptr(),
                    buffer.len(),
                    std::ptr::null_mut()
                ),
                -1
            );
        }
    }
    #[test]
    fn user_text_policy_abi_checks_utf8_bounds_and_decisions() {
        assert_eq!(narwhal_pure_core_user_text_policy_abi(), 1);
        unsafe {
            assert_eq!(
                narwhal_pure_core_classify_user_text_key(std::ptr::null(), 0),
                user_text_policy::KEY_EMPTY
            );
            assert_eq!(
                narwhal_pure_core_classify_user_text_key(std::ptr::null(), 1),
                -1
            );
            assert_eq!(
                narwhal_pure_core_classify_user_text_key([0xff].as_ptr(), 1),
                -1
            );
            let recipe = b"Narwhal3D:Recipe";
            assert_eq!(
                narwhal_pure_core_classify_user_text_key(recipe.as_ptr(), recipe.len()),
                user_text_policy::KEY_RESERVED_RECIPE
            );
            let nul_key = b"a\0b";
            assert_eq!(
                narwhal_pure_core_classify_user_text_key(nul_key.as_ptr(), nul_key.len()),
                user_text_policy::KEY_NUL_BYTE
            );
            let user_key = b"Material";
            assert_eq!(
                narwhal_pure_core_qualify_object_user_text(
                    user_text_policy::ATTACH_OBJECT,
                    user_text_policy::FLAG_OBJECT_FOUND,
                    user_key.as_ptr(),
                    user_key.len(),
                ),
                user_text_policy::DECISION_REFUSE_SDK_UNQUALIFIED
            );
            assert_eq!(
                narwhal_pure_core_qualify_object_user_text(
                    user_text_policy::ATTACH_OBJECT,
                    user_text_policy::FLAG_OBJECT_FOUND
                        | user_text_policy::FLAG_SDK_QUALIFIED
                        | user_text_policy::FLAG_PROXY_ONLY,
                    user_key.as_ptr(),
                    user_key.len(),
                ),
                user_text_policy::DECISION_REFUSE_PROXY_ONLY
            );
            assert_eq!(
                narwhal_pure_core_qualify_object_user_text(
                    user_text_policy::ATTACH_OBJECT,
                    1 << 30,
                    user_key.as_ptr(),
                    user_key.len(),
                ),
                -1
            );
        }
    }
}
