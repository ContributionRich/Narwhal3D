//! C ABI for the view-cube navigation widget (view-cube ABI 1, #1097).
//!
//! Exports:
//! - `narwhal_ui_view_cube_abi`
//! - `narwhal_ui_view_cube_layout` (projected face polygons into a caller buffer)
//! - `narwhal_ui_view_cube_hit` (3x3 cell hit, target quaternion and axis code)
//! - `narwhal_ui_view_cube_draw` (the panel's complete draw-list bytes)
//! - `narwhal_ui_view_cube_enabled` / `narwhal_ui_view_cube_set_enabled`
//!   (View-options switch, off by default)
//!
//! Status codes: 0 success, 1 invalid argument/pointer, 3 output too short
//! (writes the required byte count, no output). The pure projection/hit calls
//! allocate nothing; `draw` builds a self-contained draw list in Rust.
use crate::draw_list::MAX_FONT_ID;
use crate::view_cube::{
    draw_list, enabled, hit, layout, set_enabled, ViewCubeCell, ViewCubeColors, FACE_COUNT, NO_FACE,
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewCubeFaceOut {
    pub face: u32,
    pub visible: u32,
    pub reserved: [u32; 2],
    pub polygon: [[f64; 2]; 4],
    pub depth: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewCubeHitOut {
    pub face: u32,
    pub cell_u: u32,
    pub cell_v: u32,
    pub axis: u32,
    pub quat: [f64; 4],
    pub polygon: [[f64; 2]; 4],
}

const _: () = {
    assert!(std::mem::size_of::<ViewCubeFaceOut>() == 88);
    assert!(std::mem::align_of::<ViewCubeFaceOut>() == 8);
    assert!(std::mem::size_of::<ViewCubeHitOut>() == 112);
    assert!(std::mem::align_of::<ViewCubeHitOut>() == 8);
};

#[no_mangle]
pub extern "C" fn narwhal_ui_view_cube_abi() -> u32 {
    1
}

/// Project the navigation cube for `quat` (`(w, x, y, z)`) into the square box
/// `box[0..2]` = lower-left corner, `box[2]` = side length, in region pixels.
/// Writes exactly six [`ViewCubeFaceOut`] entries (all faces; check `visible`).
///
/// # Safety
/// `quat` must be readable for 4 `f64`, `box` for 3, and `count` writable for one
/// `usize`; `faces` writable for `capacity` entries and non-overlapping with them.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_view_cube_layout(
    quat: *const f64,
    box_origin_and_size: *const f64,
    faces: *mut ViewCubeFaceOut,
    capacity: usize,
    count: *mut usize,
) -> u32 {
    if quat.is_null() || box_origin_and_size.is_null() || count.is_null() {
        return 1;
    }
    if capacity < FACE_COUNT {
        *count = FACE_COUNT;
        return 3;
    }
    if faces.is_null() {
        return 1;
    }
    let q = [*quat, *quat.add(1), *quat.add(2), *quat.add(3)];
    let b = [
        *box_origin_and_size,
        *box_origin_and_size.add(1),
        *box_origin_and_size.add(2),
    ];
    let Some(cube) = layout(q, [b[0], b[1]], b[2]) else {
        return 1;
    };
    for (index, face) in cube.faces.iter().enumerate() {
        *faces.add(index) = ViewCubeFaceOut {
            face: face.face,
            visible: u32::from(face.visible),
            reserved: [0; 2],
            polygon: face.polygon,
            depth: face.depth,
        };
    }
    *count = FACE_COUNT;
    0
}

/// Hit test region pixel `(x, y)` against the cube in the same box.
///
/// Writes one [`ViewCubeHitOut`]; on a miss `face` is `NO_FACE` (`0xFFFFFFFF`)
/// and the status is still 0.
///
/// # Safety
/// `quat` must be readable for 4 `f64`, `box` for 3, and `output` writable for one
/// [`ViewCubeHitOut`], non-overlapping with the inputs.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_view_cube_hit(
    quat: *const f64,
    box_origin_and_size: *const f64,
    x: f64,
    y: f64,
    output: *mut ViewCubeHitOut,
    output_bytes: usize,
) -> u32 {
    if quat.is_null()
        || box_origin_and_size.is_null()
        || output.is_null()
        || output_bytes != std::mem::size_of::<ViewCubeHitOut>()
        || !x.is_finite()
        || !y.is_finite()
    {
        return 1;
    }
    let q = [*quat, *quat.add(1), *quat.add(2), *quat.add(3)];
    let b = [
        *box_origin_and_size,
        *box_origin_and_size.add(1),
        *box_origin_and_size.add(2),
    ];
    // Fail closed: with the View-options switch off there is no cube to click.
    let hit = if enabled() {
        hit(q, [b[0], b[1]], b[2], [x, y])
    } else {
        None
    };
    *output = match hit {
        Some(h) => ViewCubeHitOut {
            face: h.face,
            cell_u: h.cell_u,
            cell_v: h.cell_v,
            axis: h.axis,
            quat: h.quat,
            polygon: h.polygon,
        },
        None => ViewCubeHitOut {
            face: NO_FACE,
            ..Default::default()
        },
    };
    0
}

/// Theme colours for the panel, as plain sRGB byte ratios (0..1, alpha last).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalViewCubeColors {
    pub face_fill: [f64; 4],
    pub edge: [f64; 4],
    pub text: [f64; 4],
    pub hover: [f64; 4],
}

/// Everything a host needs to paint the cube or resolve a click.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NarwhalViewCubeDrawInput {
    pub quat: [f64; 4],
    /// `box[0..2]` = lower-left corner, `box[2]` = side length, in region pixels.
    pub box_: [f64; 3],
    /// Pixel width and height of the region the draw list is authored for.
    pub region: [u32; 2],
    /// Hovered cell: `NO_FACE` for none, else a face id and two 0..2 indices.
    pub hover: [u32; 3],
    pub font_id: u32,
    pub font_size: f64,
    pub colors: NarwhalViewCubeColors,
    pub reserved: [u32; 2],
}

const _: () = {
    assert!(std::mem::size_of::<NarwhalViewCubeColors>() == 128);
    assert!(std::mem::align_of::<NarwhalViewCubeColors>() == 8);
    assert!(std::mem::size_of::<NarwhalViewCubeDrawInput>() == 224);
    assert!(std::mem::align_of::<NarwhalViewCubeDrawInput>() == 8);
};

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
fn byte_range_raw(ptr: *const u8, len: usize) -> Option<(usize, usize)> {
    if ptr.is_null() {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(len)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

/// View-options switch state (0 off, 1 on). Off until a host enables it.
#[no_mangle]
pub extern "C" fn narwhal_ui_view_cube_enabled() -> u32 {
    u32::from(enabled())
}

/// Set the View-options switch; returns the previous state (0 or 1).
#[no_mangle]
pub extern "C" fn narwhal_ui_view_cube_set_enabled(value: u32) -> u32 {
    u32::from(set_enabled(value != 0))
}

/// Author the complete panel draw list into `out` (two-pass: `out` null or too
/// small writes only `*needed` and returns 3). An empty list is still valid and
/// paints nothing when the cube is off or no face is visible.
///
/// # Safety
/// `input` must be non-null, aligned and readable for one initialized
/// [`NarwhalViewCubeDrawInput`]; `needed` non-null, aligned and writable for one
/// `usize`. When `out_bytes > 0`, `out` must be writable for `out_bytes` bytes.
/// All three buffers must be pairwise non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_view_cube_draw(
    input: *const NarwhalViewCubeDrawInput,
    input_bytes: usize,
    out: *mut u8,
    out_bytes: usize,
    needed: *mut usize,
) -> u32 {
    if input_bytes != std::mem::size_of::<NarwhalViewCubeDrawInput>()
        || needed.is_null()
        || !is_aligned(needed)
        || (out.is_null() && out_bytes > 0)
    {
        return 1;
    }
    let input_range = byte_range(input);
    let needed_range = byte_range(needed);
    let out_range = if out_bytes > 0 {
        byte_range_raw(out, out_bytes)
    } else {
        None
    };
    let (Some(in_range), Some(need_range)) = (input_range, needed_range) else {
        return 1;
    };
    if ranges_overlap(in_range, need_range) {
        return 1;
    }
    if let Some(out_range) = out_range {
        if ranges_overlap(in_range, out_range) || ranges_overlap(need_range, out_range) {
            return 1;
        }
    }
    let req = std::ptr::read(input);
    if req.reserved != [0; 2]
        || req.font_id > MAX_FONT_ID
        || (req.hover[0] != NO_FACE && req.hover[0] >= FACE_COUNT as u32)
        || req.hover[1] > 2
        || req.hover[2] > 2
    {
        return 1;
    }
    let colors = ViewCubeColors {
        face_fill: req.colors.face_fill,
        edge: req.colors.edge,
        text: req.colors.text,
        hover: req.colors.hover,
    };
    let hover = if req.hover[0] == NO_FACE {
        None
    } else {
        Some(ViewCubeCell {
            face: req.hover[0],
            u: req.hover[1],
            v: req.hover[2],
        })
    };
    let bytes = match draw_list(
        req.quat,
        req.box_,
        req.region,
        hover,
        colors,
        req.font_id,
        req.font_size,
        enabled(),
    ) {
        Ok(bytes) => bytes,
        Err(_) => return 1,
    };
    std::ptr::write(needed, bytes.len());
    if out_range.is_none() || out_bytes < bytes.len() {
        return 3;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    0
}
