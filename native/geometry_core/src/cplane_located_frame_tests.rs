//! CPlane Surface pick on a LOCATED face: the exact frame must apply the face's placement
//! exactly once. Replaces the Python-binding `Moved(TopLoc_Location)` check of
//! `spike/test_cplane_options.py`; recipe replay and exact transforms bake placements, so
//! only a native fixture can still hand the query a face that carries a location.
use crate::exact_conversion::{narwhal_geometry_core_nearest_face_v1, NEAREST_FACE_VALUES};
use crate::*;

/// The adapter's moved-cylinder family: axis (1, 2, 3) through (3, -2, 1), radius 2,
/// height 6, then MOVED by a (20, -5, 11) location.
const MOVED_CYLINDER: u32 = 281;

fn located_cylinder() -> Vec<u8> {
    let mut required = 0usize;
    let mut face = 0u64;
    let status = unsafe {
        narwhal_occt_adapter_make_surface_family_fixture(
            MOVED_CYLINDER,
            std::ptr::null_mut(),
            0,
            &mut required,
            &mut face,
        )
    };
    assert!(
        status == ADAPTER_OK || status == ADAPTER_BUFFER_TOO_SMALL,
        "{status}"
    );
    let mut bytes = vec![0u8; required];
    let status = unsafe {
        narwhal_occt_adapter_make_surface_family_fixture(
            MOVED_CYLINDER,
            bytes.as_mut_ptr(),
            bytes.len(),
            &mut required,
            &mut face,
        )
    };
    assert_eq!(status, ADAPTER_OK);
    bytes
}

fn frame(bytes: &[u8], mode: u32, p: [f64; 3]) -> [f64; NEAREST_FACE_VALUES] {
    let mut out = [0f64; NEAREST_FACE_VALUES];
    let found = unsafe {
        narwhal_geometry_core_nearest_face_v1(
            bytes.as_ptr(),
            bytes.len(),
            mode,
            p.as_ptr(),
            out.as_mut_ptr(),
        )
    };
    assert_eq!(found, 1, "no frame on the located cylinder");
    out
}

#[test]
fn located_cylinder_frame_applies_its_placement_once() {
    let bytes = located_cylinder();
    let n = 14f64.sqrt();
    let axis = [1. / n, 2. / n, 3. / n];
    // Radial direction perpendicular to the axis: axis x Z, normalised.
    let m = 5f64.sqrt();
    let radial = [2. / m, -1. / m, 0.];
    // Mid-height on the moved axis: (3, -2, 1) + (20, -5, 11) + 3 * axis.
    let centre = [23. + 3. * axis[0], -7. + 3. * axis[1], 12. + 3. * axis[2]];
    let pick = [0, 1, 2].map(|i| centre[i] + 5. * radial[i]);
    let foot = [0, 1, 2].map(|i| centre[i] + 2. * radial[i]);
    let f = frame(&bytes, 1, pick);
    for i in 0..3 {
        assert!(
            (f[i] - foot[i]).abs() < 1e-7,
            "foot {:?} != {foot:?}",
            &f[..3]
        );
    }
    let length = (f[9] * f[9] + f[10] * f[10] + f[11] * f[11]).sqrt();
    let dot = (0..3).map(|i| f[9 + i] / length * radial[i]).sum::<f64>();
    assert!(
        (dot - 1.).abs() < 1e-9,
        "normal {:?} is not outward radial",
        &f[9..12]
    );
    // du and dv are tangent: both perpendicular to the outward normal.
    for start in [3, 6] {
        let t = (0..3).map(|i| f[start + i] * radial[i]).sum::<f64>();
        assert!(
            t.abs() < 1e-7,
            "derivative {start} leaves the tangent plane ({t})"
        );
    }
}

/// Surface IgnoreTrims (mode 3) past the end of the same moved cylinder.
#[test]
fn located_cylinder_s_whole_surface_applies_its_placement_once() {
    let bytes = located_cylinder();
    let n = 14f64.sqrt();
    let axis = [1. / n, 2. / n, 3. / n];
    let m = 5f64.sqrt();
    let radial = [2. / m, -1. / m, 0.];
    // 25 along the moved axis, where the cylinder is 6 high.
    let centre = [
        23. + 25. * axis[0],
        -7. + 25. * axis[1],
        12. + 25. * axis[2],
    ];
    let pick = [0, 1, 2].map(|i| centre[i] + 5. * radial[i]);
    let foot = [0, 1, 2].map(|i| centre[i] + 2. * radial[i]);
    let f = frame(&bytes, 3, pick);
    for i in 0..3 {
        assert!(
            (f[i] - foot[i]).abs() < 1e-7,
            "foot {:?} != {foot:?}",
            &f[..3]
        );
    }
    let length = (f[9] * f[9] + f[10] * f[10] + f[11] * f[11]).sqrt();
    let dot = (0..3).map(|i| f[9 + i] / length * radial[i]).sum::<f64>();
    assert!((dot - 1.).abs() < 1e-9, "normal {:?}", &f[9..12]);
}
