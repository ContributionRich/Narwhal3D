//! C ABI for orbit-pivot policy and turntable orbit math (orbit-pivot ABI 1, #512).
use crate::orbit_pivot::{orbit_around_pivot, resolve_orbit_pivot};

/// Fixed 56-byte input for [`narwhal_ui_orbit_pivot_resolve`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OrbitPivotResolveInput {
    pub rotate_around_gumball: u8,
    pub gumball_visible: u8,
    pub _pad: [u8; 6],
    pub gumball_origin: [f64; 3],
    pub view_location: [f64; 3],
}

/// Fixed 32-byte output for [`narwhal_ui_orbit_pivot_resolve`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OrbitPivotResolveOutput {
    pub use_gumball_pivot: u8,
    pub _pad: [u8; 7],
    pub pivot: [f64; 3],
}

/// Fixed 104-byte input for [`narwhal_ui_orbit_pivot_step`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OrbitPivotStepInput {
    pub view_location: [f64; 3],
    pub view_rotation_wxyz: [f64; 4],
    pub pivot: [f64; 3],
    pub dx_px: f64,
    pub dy_px: f64,
    pub sensitivity: f64,
}

/// Fixed 56-byte output for [`narwhal_ui_orbit_pivot_step`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OrbitPivotStepOutput {
    pub view_location: [f64; 3],
    pub view_rotation_wxyz: [f64; 4],
}

#[no_mangle]
pub extern "C" fn narwhal_ui_orbit_pivot_abi() -> u32 {
    1
}

/// Resolve the orbit pivot for a view-rotation drag.
/// Status: 0 success, 1 argument error (nothing written). Pure: no registry or allocation.
///
/// # Safety
/// `input` must be aligned and readable for one `OrbitPivotResolveInput`; `output` must be
/// aligned and writable for one `OrbitPivotResolveOutput`. They must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_orbit_pivot_resolve(
    input: *const OrbitPivotResolveInput,
    input_bytes: usize,
    output: *mut OrbitPivotResolveOutput,
    output_bytes: usize,
) -> u32 {
    if input.is_null()
        || output.is_null()
        || input_bytes != std::mem::size_of::<OrbitPivotResolveInput>()
        || output_bytes != std::mem::size_of::<OrbitPivotResolveOutput>()
    {
        return 1;
    }
    let req = *input;
    if req.rotate_around_gumball > 1 || req.gumball_visible > 1 {
        return 1;
    }
    let Some(decision) = resolve_orbit_pivot(
        req.rotate_around_gumball != 0,
        req.gumball_visible != 0,
        req.gumball_origin,
        req.view_location,
    ) else {
        return 1;
    };
    *output = OrbitPivotResolveOutput {
        use_gumball_pivot: u8::from(decision.use_gumball_pivot),
        _pad: [0; 7],
        pivot: decision.pivot,
    };
    0
}

/// Compute one turntable orbit step around an arbitrary 3D pivot.
/// Status: 0 success, 1 argument error (nothing written). Pure: no registry or allocation.
///
/// # Safety
/// `input` must be aligned and readable for one `OrbitPivotStepInput`; `output` must be
/// aligned and writable for one `OrbitPivotStepOutput`. They must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_ui_orbit_pivot_step(
    input: *const OrbitPivotStepInput,
    input_bytes: usize,
    output: *mut OrbitPivotStepOutput,
    output_bytes: usize,
) -> u32 {
    if input.is_null()
        || output.is_null()
        || input_bytes != std::mem::size_of::<OrbitPivotStepInput>()
        || output_bytes != std::mem::size_of::<OrbitPivotStepOutput>()
    {
        return 1;
    }
    let req = *input;
    let Some(step) = orbit_around_pivot(
        req.view_location,
        req.view_rotation_wxyz,
        req.pivot,
        req.dx_px,
        req.dy_px,
        req.sensitivity,
    ) else {
        return 1;
    };
    *output = OrbitPivotStepOutput {
        view_location: step.view_location,
        view_rotation_wxyz: step.view_rotation_wxyz,
    };
    0
}
