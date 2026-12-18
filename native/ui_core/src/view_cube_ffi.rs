//! C ABI for the view-cube navigation widget (view-cube ABI 1, #1097).
//!
//! Exports:
//! - `narwhal_ui_view_cube_abi`
//! - `narwhal_ui_view_cube_layout` (projected face polygons into a caller buffer)
//! - `narwhal_ui_view_cube_hit` (3x3 cell hit, target quaternion and axis code)
//!
//! Status codes: 0 success, 1 invalid argument/pointer, 3 output too short
//! (writes the required count, no faces). Pure: no registry or allocation.
use crate::view_cube::{hit, layout, FACE_COUNT, NO_FACE};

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
    let hit = hit(q, [b[0], b[1]], b[2], [x, y]);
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
