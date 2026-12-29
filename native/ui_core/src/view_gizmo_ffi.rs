//! C ABI for the axis orientation gizmo (view-gizmo ABI 1, #1307).
//!
//! Additive alongside the existing view-cube ABI 1 (#1097): none of the
//! `narwhal_ui_view_cube_*` exports, structs or the `ViewCube` routing stage
//! change. The gizmo's endpoint layout, hit test, draw list and independent
//! View-options switch are exposed under their own `narwhal_ui_view_gizmo_*`
//! export family.
//!
//! Exports:
//! - `narwhal_ui_view_gizmo_abi`
//! - `narwhal_ui_view_gizmo_layout` (six projected endpoints into a caller buffer)
//! - `narwhal_ui_view_gizmo_hit` (front-most endpoint, hover-inside flag, target quaternion)
//! - `narwhal_ui_view_gizmo_draw` (the complete NWDL draw-list bytes)
//! - `narwhal_ui_view_gizmo_enabled` / `narwhal_ui_view_gizmo_set_enabled`
//!   (View-options switch, off by default)
//!
//! Status codes: 0 success, 1 invalid argument/pointer, 3 output too short
//! (writes the required count/bytes, no output). The pure projection/hit calls
//! allocate nothing; `draw` builds a self-contained draw list in Rust.
use crate::draw_list::MAX_FONT_ID;
use crate::view_gizmo::{
    draw_list, enabled, hit, layout, pointer_inside, set_enabled, target_quat, AxisGizmoColors,
    AxisGizmoOptions, GizmoAxis, Rect, AXIS_COUNT, NO_AXIS,
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewGizmoEndpointOut {
    pub axis: u32,
    pub reserved: u32,
    pub center: [f64; 2],
    pub radius: f64,
    pub depth: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewGizmoHitOut {
    /// Endpoint code `0..5`, or [`NO_AXIS`] (`0xFFFFFFFF`) on a miss/while off.
    pub axis: u32,
    /// 1 when the pointer is inside the gizmo's circular footprint.
    pub inside: u32,
    pub reserved: [u32; 2],
    /// Target view quaternion `(w, x, y, z)`; zero on a miss.
    pub quat: [f64; 4],
    pub center: [f64; 2],
    pub radius: f64,
    pub depth: f64,
}

const _: () = {
    assert!(std::mem::size_of::<ViewGizmoEndpointOut>() == 40);
    assert!(std::mem::align_of::<ViewGizmoEndpointOut>() == 8);
    assert!(std::mem::size_of::<ViewGizmoHitOut>() == 80);
    assert!(std::mem::align_of::<ViewGizmoHitOut>() == 8);
};

#[no_mangle]
pub extern "C" fn narwhal_ui_view_gizmo_abi() -> u32 {
    1
}

/// Project the six axis endpoints for `quat` (`(w, x, y, z)`) into the square box
/// `box[0..2]` = lower-left corner, `box[2]` = side length, in region pixels.
/// Writes endpoints back to front (farthest first); `axis` is `0..5` in
/// [`GizmoAxis`] order. While the View-options switch is off this writes
/// `*count = 0` and returns 0 (fail closed).
///
/// # Safety
/// `quat` must be readable for 4 `f64`, `box` for 3, and `count` writable for one
/// `usize`; `endpoints` writable for `capacity` entries and non-overlapping with them.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_view_gizmo_layout(
    quat: *const f64,
    box_origin_and_size: *const f64,
    endpoints: *mut ViewGizmoEndpointOut,
    capacity: usize,
    count: *mut usize,
) -> u32 {
    if quat.is_null() || box_origin_and_size.is_null() || count.is_null() {
        return 1;
    }
    if capacity < AXIS_COUNT {
        *count = AXIS_COUNT;
        return 3;
    }
    if endpoints.is_null() {
        return 1;
    }
    let q = [*quat, *quat.add(1), *quat.add(2), *quat.add(3)];
    let b = [
        *box_origin_and_size,
        *box_origin_and_size.add(1),
        *box_origin_and_size.add(2),
    ];
    let rect = Rect::square(b[0], b[1], b[2]);
    let opts = AxisGizmoOptions { enabled: true };
    let Some(projected) = layout(q, rect, &opts) else {
        return 1;
    };
    if !enabled() {
        *count = 0;
        return 0;
    }
    for (index, endpoint) in projected.iter().enumerate() {
        *endpoints.add(index) = ViewGizmoEndpointOut {
            axis: endpoint.axis.code(),
            reserved: 0,
            center: endpoint.center,
            radius: endpoint.radius,
            depth: endpoint.depth,
        };
    }
    *count = AXIS_COUNT;
    0
}

/// Hit test region pixel `(x, y)` against the gizmo in the same box.
///
/// Writes one [`ViewGizmoHitOut`]; on a miss `axis` is `NO_AXIS` (`0xFFFFFFFF`)
/// and the status is still 0. `inside` reports whether the pointer is in the
/// circular hover footprint. While the View-options switch is off the hit fails
/// closed (`axis = NO_AXIS`, `inside = 0`, no target quaternion).
///
/// # Safety
/// `quat` must be readable for 4 `f64`, `box` for 3, and `output` writable for one
/// [`ViewGizmoHitOut`], non-overlapping with the inputs.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_view_gizmo_hit(
    quat: *const f64,
    box_origin_and_size: *const f64,
    x: f64,
    y: f64,
    output: *mut ViewGizmoHitOut,
    output_bytes: usize,
) -> u32 {
    if quat.is_null()
        || box_origin_and_size.is_null()
        || output.is_null()
        || output_bytes != std::mem::size_of::<ViewGizmoHitOut>()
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
    let mut result = ViewGizmoHitOut {
        axis: NO_AXIS,
        ..Default::default()
    };
    if enabled() {
        let rect = Rect::square(b[0], b[1], b[2]);
        let opts = AxisGizmoOptions { enabled: true };
        if let Some(endpoints) = layout(q, rect, &opts) {
            let point = [x, y];
            let inside = pointer_inside(rect, &opts, point);
            if let Some(axis) = hit(&endpoints, point) {
                if let Some(endpoint) = endpoints.iter().find(|e| e.axis == axis) {
                    if let Some(quat) = target_quat(axis, q) {
                        result = ViewGizmoHitOut {
                            axis: axis.code(),
                            inside: u32::from(inside),
                            reserved: [0; 2],
                            quat,
                            center: endpoint.center,
                            radius: endpoint.radius,
                            depth: endpoint.depth,
                        };
                    }
                }
            } else {
                result.inside = u32::from(inside);
            }
        }
    }
    *output = result;
    0
}

/// Theme colours for the gizmo, as plain sRGB byte ratios (0..1, alpha last).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NarwhalViewGizmoColors {
    pub axis_x: [f64; 4],
    pub axis_y: [f64; 4],
    pub axis_z: [f64; 4],
    pub backdrop: [f64; 4],
    pub text: [f64; 4],
    pub hover: [f64; 4],
}

/// Everything a host needs to paint the gizmo or resolve a click/hover.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NarwhalViewGizmoDrawInput {
    pub quat: [f64; 4],
    /// `box_[0..2]` = lower-left corner, `box_[2]` = side length, in region pixels.
    pub box_: [f64; 3],
    /// Pixel width and height of the region the draw list is authored for.
    pub region: [u32; 2],
    /// Hovered endpoint code `0..5`, or `NO_AXIS` for none.
    pub hover_axis: u32,
    /// 1 while the pointer is inside the circular hover footprint.
    pub pointer_inside: u32,
    pub font_id: u32,
    pub reserved: u32,
    pub font_size: f64,
    pub colors: NarwhalViewGizmoColors,
}

const _: () = {
    assert!(std::mem::size_of::<NarwhalViewGizmoColors>() == 192);
    assert!(std::mem::align_of::<NarwhalViewGizmoColors>() == 8);
    assert!(std::mem::size_of::<NarwhalViewGizmoDrawInput>() == 280);
    assert!(std::mem::align_of::<NarwhalViewGizmoDrawInput>() == 8);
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

/// View-options switch state for the axis orientation gizmo (0 off, 1 on).
/// Independent of the view-cube switch and off until a host enables it.
#[no_mangle]
pub extern "C" fn narwhal_ui_view_gizmo_enabled() -> u32 {
    u32::from(enabled())
}

/// Set the gizmo's View-options switch; returns its previous state (0 or 1).
/// Does not change the view cube's switch.
#[no_mangle]
pub extern "C" fn narwhal_ui_view_gizmo_set_enabled(value: u32) -> u32 {
    u32::from(set_enabled(value != 0))
}

/// Author the complete gizmo draw list into `out` (two-pass: `out` null or too
/// small writes only `*needed` and returns 3). An empty list is still valid and
/// paints nothing when the gizmo is off.
///
/// # Safety
/// `input` must be non-null, aligned and readable for one initialized
/// [`NarwhalViewGizmoDrawInput`]; `needed` non-null, aligned and writable for one
/// `usize`. When `out_bytes > 0`, `out` must be writable for `out_bytes` bytes.
/// All three buffers must be pairwise non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_view_gizmo_draw(
    input: *const NarwhalViewGizmoDrawInput,
    input_bytes: usize,
    out: *mut u8,
    out_bytes: usize,
    needed: *mut usize,
) -> u32 {
    if input_bytes != std::mem::size_of::<NarwhalViewGizmoDrawInput>()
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
    if req.reserved != 0
        || req.font_id > MAX_FONT_ID
        || req.pointer_inside > 1
        || (req.hover_axis != NO_AXIS && GizmoAxis::from_code(req.hover_axis).is_none())
    {
        return 1;
    }
    let colors = AxisGizmoColors {
        axis_x: req.colors.axis_x,
        axis_y: req.colors.axis_y,
        axis_z: req.colors.axis_z,
        backdrop: req.colors.backdrop,
        text: req.colors.text,
        hover: req.colors.hover,
    };
    let hover = if req.hover_axis == NO_AXIS {
        None
    } else {
        GizmoAxis::from_code(req.hover_axis)
    };
    let bytes = match draw_list(
        req.quat,
        req.box_,
        req.region,
        hover,
        req.pointer_inside != 0,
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
