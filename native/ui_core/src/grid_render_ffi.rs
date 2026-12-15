//! Additive CPlane grid-render C ABI 1 (#477).
//!
//! Exports:
//! - `narwhal_ui_grid_render_abi`
//! - `narwhal_ui_grid_render_parameters`
//!
//! Status codes:
//! - `0`: OK (`*out_visible` is `1` when drawable and `*output` holds shader params;
//!   `0` when hidden or spacing is non-positive/non-finite and `*output` is zeroed)
//! - `1`: ERR_ARG (null/unaligned pointer, wrong struct byte size, overlapping buffers,
//!   unknown flag bits, or nonzero reserved field; zero writes to outputs)
//! - `2`: ERR_LINE_WIDTH (`line_width` is non-finite or `<= 0.0`; zero writes)
//! - `3`: ERR_RANGE (grid dimensions exceed GPU float range `1e-30..=1e30`; zero writes)

use crate::grid_render::{grid_parameters, GridParamError, GridSettings};

pub const STATUS_OK: u32 = 0;
pub const STATUS_ERR_ARG: u32 = 1;
pub const STATUS_ERR_LINE_WIDTH: u32 = 2;
pub const STATUS_ERR_RANGE: u32 = 3;

pub const FLAG_SHOW_GRID: u32 = 1 << 0;
pub const FLAG_SHOW_AXES: u32 = 1 << 1;
const VALID_FLAGS: u32 = FLAG_SHOW_GRID | FLAG_SHOW_AXES;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalGridRenderInput {
    pub spacing: f64,
    pub line_count: i64,
    pub major_every: i64,
    pub line_width: f64,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalGridRenderParams {
    pub spacing: f64,
    pub line_count: f64,
    pub major_every: f64,
    pub line_width: f64,
}

#[inline]
fn is_aligned<T>(ptr: *const T) -> bool {
    (ptr as usize).is_multiple_of(std::mem::align_of::<T>())
}

#[inline]
fn byte_range<T>(ptr: *const T) -> Option<(usize, usize)> {
    if ptr.is_null() || !is_aligned(ptr) {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(std::mem::size_of::<T>())?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

#[no_mangle]
pub extern "C" fn narwhal_ui_grid_render_abi() -> u32 {
    1
}

/// Validate CPlane grid settings and compute the `gridParams` shader uniform tuple.
///
/// All pointer, alignment, size, and pairwise overlap checks run strictly before any
/// memory read or write. Never forms `&mut` over uninitialized caller memory.
/// Performs zero writes to `output` or `out_visible` on any nonzero error status.
///
/// # Safety
/// - `input` must be non-null, aligned, and readable for one initialized `NarwhalGridRenderInput`.
/// - `output` must be non-null, aligned, and writable for one `NarwhalGridRenderParams`
///   (may be uninitialized).
/// - `out_visible` must be non-null, aligned, and writable for one `u32` (may be uninitialized).
/// - `input`, `output`, and `out_visible` must be pairwise non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_grid_render_parameters(
    input: *const NarwhalGridRenderInput,
    input_bytes: usize,
    output: *mut NarwhalGridRenderParams,
    output_bytes: usize,
    out_visible: *mut u32,
) -> u32 {
    if input_bytes != std::mem::size_of::<NarwhalGridRenderInput>()
        || output_bytes != std::mem::size_of::<NarwhalGridRenderParams>()
    {
        return STATUS_ERR_ARG;
    }
    let (Some(in_range), Some(out_range), Some(vis_range)) = (
        byte_range(input),
        byte_range(output),
        byte_range(out_visible),
    ) else {
        return STATUS_ERR_ARG;
    };
    if ranges_overlap(in_range, out_range)
        || ranges_overlap(in_range, vis_range)
        || ranges_overlap(out_range, vis_range)
    {
        return STATUS_ERR_ARG;
    }

    let req = std::ptr::read(input);
    if (req.flags & !VALID_FLAGS) != 0 || req.reserved != 0 {
        return STATUS_ERR_ARG;
    }

    let settings = GridSettings {
        spacing: req.spacing,
        line_count: req.line_count,
        major_every: req.major_every,
        show_grid: (req.flags & FLAG_SHOW_GRID) != 0,
        show_axes: (req.flags & FLAG_SHOW_AXES) != 0,
    };

    match grid_parameters(settings, req.line_width) {
        Ok(Some(params)) => {
            std::ptr::write(
                output,
                NarwhalGridRenderParams {
                    spacing: params.spacing,
                    line_count: params.line_count,
                    major_every: params.major_every,
                    line_width: params.line_width,
                },
            );
            std::ptr::write(out_visible, 1);
            STATUS_OK
        }
        Ok(None) => {
            std::ptr::write(output, NarwhalGridRenderParams::default());
            std::ptr::write(out_visible, 0);
            STATUS_OK
        }
        Err(GridParamError::InvalidLineWidth) => STATUS_ERR_LINE_WIDTH,
        Err(GridParamError::DimensionsOutOfRange) => STATUS_ERR_RANGE,
    }
}
