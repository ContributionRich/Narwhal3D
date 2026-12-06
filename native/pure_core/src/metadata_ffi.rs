//! Stateless bridges for reviewed metadata ports. Caller-owned buffers only.
use crate::{
    aci_colors, checked_slice, checked_slice_mut, output_layer, printwidths, raw_span_is_valid,
};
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

/// Resolve `Project` `OutputLayer` policy for CPlane projection scope.
///
/// Writes `-1` to `out_layer` when the active/current layer should be used, or
/// the non-negative input layer index when `OutputLayer=Input`.
/// Returns `0` on acceptance, `1` when `TargetObject` is refused as unimplemented,
/// `2` on invalid mode or negative input layer, and `-1` on malformed ABI inputs.
/// On non-zero return codes `out_layer` is never written.
///
/// # Safety
/// `mode` must reference `mode_len` readable bytes (or be null when `mode_len == 0`),
/// `out_layer` must reference one writable aligned `i32`, and their byte spans
/// must not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_project_output_layer(
    mode: *const u8,
    mode_len: usize,
    has_input_layer: u8,
    input_layer: i32,
    out_layer: *mut i32,
) -> i32 {
    if mode_len > MAX_INPUT || has_input_layer > 1 {
        return -1;
    }
    if !raw_span_is_valid(out_layer.cast_const(), 1) {
        return -1;
    }
    let Some(bytes) = (unsafe { checked_slice(mode, mode_len) }) else {
        return -1;
    };
    if mode_len > 0 {
        let mode_start = mode as usize;
        let mode_end = mode_start + mode_len;
        let out_start = out_layer as usize;
        let out_end = out_start + std::mem::size_of::<i32>();
        if mode_start < out_end && out_start < mode_end {
            return -1;
        }
    }
    let Ok(mode_text) = std::str::from_utf8(bytes) else {
        return -1;
    };
    let input = (has_input_layer != 0).then_some(input_layer);
    match output_layer::resolve_project_output_layer(mode_text, input) {
        Ok(None) => {
            unsafe { out_layer.write(-1) };
            0
        }
        Ok(Some(layer)) => {
            unsafe { out_layer.write(layer) };
            0
        }
        Err(output_layer::ProjectOutputLayerError::TargetObjectUnsupported) => 1,
        Err(output_layer::ProjectOutputLayerError::InvalidMode) => 2,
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
    fn project_output_layer_resolves_current_input_and_refusals() {
        let mut out = 99i32;
        unsafe {
            assert_eq!(
                narwhal_pure_core_project_output_layer(b"Current".as_ptr(), 7, 1, 2, &mut out),
                0
            );
            assert_eq!(out, -1);

            assert_eq!(
                narwhal_pure_core_project_output_layer(b"Input".as_ptr(), 5, 1, 2, &mut out),
                0
            );
            assert_eq!(out, 2);

            assert_eq!(
                narwhal_pure_core_project_output_layer(b"Input".as_ptr(), 5, 0, -1, &mut out),
                0
            );
            assert_eq!(out, -1);

            out = 77;
            assert_eq!(
                narwhal_pure_core_project_output_layer(
                    b"TargetObject".as_ptr(),
                    12,
                    1,
                    2,
                    &mut out
                ),
                1
            );
            assert_eq!(out, 77);

            assert_eq!(
                narwhal_pure_core_project_output_layer(b"Invalid".as_ptr(), 7, 1, 2, &mut out),
                2
            );
            assert_eq!(out, 77);

            assert_eq!(
                narwhal_pure_core_project_output_layer(b"Input".as_ptr(), 5, 1, -1, &mut out),
                2
            );
            assert_eq!(out, 77);

            assert_eq!(
                narwhal_pure_core_project_output_layer(std::ptr::null(), 1, 1, 0, &mut out),
                -1
            );
            assert_eq!(
                narwhal_pure_core_project_output_layer([0xff].as_ptr(), 1, 0, 0, &mut out),
                -1
            );
            assert_eq!(
                narwhal_pure_core_project_output_layer(b"Current".as_ptr(), 7, 2, 0, &mut out),
                -1
            );
            assert_eq!(
                narwhal_pure_core_project_output_layer(
                    b"Current".as_ptr(),
                    7,
                    0,
                    0,
                    std::ptr::null_mut()
                ),
                -1
            );
            // Overlapping mode and out_layer pointers must be refused cleanly.
            let mut overlap = [0i32; 1];
            assert_eq!(
                narwhal_pure_core_project_output_layer(
                    overlap.as_ptr().cast::<u8>(),
                    4,
                    0,
                    0,
                    overlap.as_mut_ptr()
                ),
                -1
            );
            // Uninitialized caller-owned out_layer must be accepted and initialized on success.
            let mut uninit = std::mem::MaybeUninit::<i32>::uninit();
            assert_eq!(
                narwhal_pure_core_project_output_layer(
                    b"Input".as_ptr(),
                    5,
                    1,
                    4,
                    uninit.as_mut_ptr()
                ),
                0
            );
            assert_eq!(uninit.assume_init(), 4);
        }
    }
}
