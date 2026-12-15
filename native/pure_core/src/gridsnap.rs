//! CPlane-aware Grid Snap computation.
//!
//! The retained reference help does not specify tie behavior. OURS: exact half-spacing ties round
//! symmetrically away from zero.

const OK: i32 = 0;
const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const FRAME_TOLERANCE: f64 = 1.0e-12;

#[derive(Clone, Copy, Debug)]
struct V3([f64; 3]);

impl V3 {
    fn sub(self, other: Self) -> Self {
        Self([
            self.0[0] - other.0[0],
            self.0[1] - other.0[1],
            self.0[2] - other.0[2],
        ])
    }

    fn add(self, other: Self) -> Self {
        Self([
            self.0[0] + other.0[0],
            self.0[1] + other.0[1],
            self.0[2] + other.0[2],
        ])
    }

    fn scale(self, value: f64) -> Self {
        Self([self.0[0] * value, self.0[1] * value, self.0[2] * value])
    }

    fn dot(self, other: Self) -> f64 {
        self.0[0] * other.0[0] + self.0[1] * other.0[1] + self.0[2] * other.0[2]
    }

    fn cross(self, other: Self) -> Self {
        Self([
            self.0[1] * other.0[2] - self.0[2] * other.0[1],
            self.0[2] * other.0[0] - self.0[0] * other.0[2],
            self.0[0] * other.0[1] - self.0[1] * other.0[0],
        ])
    }

    fn finite(self) -> bool {
        self.0.iter().all(|value| value.is_finite())
    }
}

fn valid_frame(x: V3, y: V3, z: V3) -> bool {
    let unit = |axis: V3| (axis.dot(axis) - 1.0).abs() <= FRAME_TOLERANCE;
    unit(x)
        && unit(y)
        && unit(z)
        && x.dot(y).abs() <= FRAME_TOLERANCE
        && y.dot(z).abs() <= FRAME_TOLERANCE
        && z.dot(x).abs() <= FRAME_TOLERANCE
        && x.cross(y)
            .sub(z)
            .0
            .iter()
            .all(|v| v.abs() <= FRAME_TOLERANCE)
}

fn snap_components(
    point: V3,
    origin: V3,
    x: V3,
    y: V3,
    z: V3,
    spacing: f64,
    include_w: bool,
) -> Option<V3> {
    if !point.finite()
        || !origin.finite()
        || !x.finite()
        || !y.finite()
        || !z.finite()
        || !spacing.is_finite()
        || spacing <= 0.0
        || !valid_frame(x, y, z)
    {
        return None;
    }

    let relative = point.sub(origin);
    if !relative.finite() {
        return None;
    }
    let u = relative.dot(x);
    let v = relative.dot(y);
    let w = relative.dot(z);
    if !u.is_finite() || !v.is_finite() || !w.is_finite() {
        return None;
    }

    // OURS: f64::round is deterministic and rounds half ties away from zero.
    let snapped_u = (u / spacing).round() * spacing;
    let snapped_v = (v / spacing).round() * spacing;
    let snapped_w = if include_w {
        (w / spacing).round() * spacing
    } else {
        0.0
    };
    let result = origin
        .add(x.scale(snapped_u))
        .add(y.scale(snapped_v))
        .add(z.scale(snapped_w));
    (snapped_u.is_finite() && snapped_v.is_finite() && snapped_w.is_finite() && result.finite())
        .then_some(result)
}

fn snap(point: V3, origin: V3, x: V3, y: V3, z: V3, spacing: f64) -> Option<V3> {
    snap_components(point, origin, x, y, z, spacing, false)
}

fn snap_3d(point: V3, origin: V3, x: V3, y: V3, z: V3, spacing: f64) -> Option<V3> {
    snap_components(point, origin, x, y, z, spacing, true)
}

unsafe fn read_v3(ptr: *const f64) -> Option<V3> {
    let values = unsafe { crate::checked_slice(ptr, 3) }?;
    Some(V3([values[0], values[1], values[2]]))
}

/// Snap a world point to the U/V grid of a validated orthonormal, right-handed
/// CPlane and write a world point whose local W coordinate is exactly zero.
///
/// Returns zero on success and a negative status on rejection. The output is
/// untouched on every failure.
///
/// # Safety
///
/// Each input pointer must reference three initialized `f64` values. `output`
/// must reference three writable `f64` values and must not overlap an input.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_grid_snap(
    point: *const f64,
    origin: *const f64,
    x_axis: *const f64,
    y_axis: *const f64,
    z_axis: *const f64,
    spacing: f64,
    output: *mut f64,
) -> i32 {
    if output.is_null() {
        return ERR_NULL;
    }
    let Some(point) = (unsafe { read_v3(point) }) else {
        return ERR_NULL;
    };
    let Some(origin) = (unsafe { read_v3(origin) }) else {
        return ERR_NULL;
    };
    let Some(x_axis) = (unsafe { read_v3(x_axis) }) else {
        return ERR_NULL;
    };
    let Some(y_axis) = (unsafe { read_v3(y_axis) }) else {
        return ERR_NULL;
    };
    let Some(z_axis) = (unsafe { read_v3(z_axis) }) else {
        return ERR_NULL;
    };
    let Some(result) = snap(point, origin, x_axis, y_axis, z_axis, spacing) else {
        return ERR_INPUT;
    };
    let Some(output) = (unsafe { crate::checked_slice_mut(output, 3) }) else {
        return ERR_NULL;
    };
    output.copy_from_slice(&result.0);
    OK
}

/// Snap all three local CPlane coordinates. This is for unconstrained 3-D
/// manipulation; ordinary command-point Grid Snap intentionally remains U/V-only.
///
/// # Safety
///
/// The pointer contract is identical to [`narwhal_pure_core_grid_snap`].
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_grid_snap_3d(
    point: *const f64,
    origin: *const f64,
    x_axis: *const f64,
    y_axis: *const f64,
    z_axis: *const f64,
    spacing: f64,
    output: *mut f64,
) -> i32 {
    if output.is_null() {
        return ERR_NULL;
    }
    let Some(point) = (unsafe { read_v3(point) }) else {
        return ERR_NULL;
    };
    let Some(origin) = (unsafe { read_v3(origin) }) else {
        return ERR_NULL;
    };
    let Some(x_axis) = (unsafe { read_v3(x_axis) }) else {
        return ERR_NULL;
    };
    let Some(y_axis) = (unsafe { read_v3(y_axis) }) else {
        return ERR_NULL;
    };
    let Some(z_axis) = (unsafe { read_v3(z_axis) }) else {
        return ERR_NULL;
    };
    let Some(result) = snap_3d(point, origin, x_axis, y_axis, z_axis, spacing) else {
        return ERR_INPUT;
    };
    let Some(output) = (unsafe { crate::checked_slice_mut(output, 3) }) else {
        return ERR_NULL;
    };
    output.copy_from_slice(&result.0);
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP: (V3, V3, V3) = (
        V3([1.0, 0.0, 0.0]),
        V3([0.0, 1.0, 0.0]),
        V3([0.0, 0.0, 1.0]),
    );

    fn close(actual: V3, expected: [f64; 3]) {
        for (a, e) in actual.0.into_iter().zip(expected) {
            assert!((a - e).abs() <= 1.0e-12, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn top_front_and_right_project_to_their_cplanes() {
        let origin = V3([0.0, 0.0, 0.0]);
        close(
            snap(V3([1.2, -2.6, 9.0]), origin, TOP.0, TOP.1, TOP.2, 1.0).unwrap(),
            [1.0, -3.0, 0.0],
        );
        close(
            snap(
                V3([1.2, 9.0, -2.6]),
                origin,
                V3([1.0, 0.0, 0.0]),
                V3([0.0, 0.0, 1.0]),
                V3([0.0, -1.0, 0.0]),
                1.0,
            )
            .unwrap(),
            [1.0, 0.0, -3.0],
        );
        close(
            snap(
                V3([9.0, 1.2, -2.6]),
                origin,
                V3([0.0, 1.0, 0.0]),
                V3([0.0, 0.0, 1.0]),
                V3([1.0, 0.0, 0.0]),
                1.0,
            )
            .unwrap(),
            [0.0, 1.0, -3.0],
        );
    }

    #[test]
    fn moved_rotated_plane_uses_local_uv_not_world_xy() {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let origin = V3([10.0, -4.0, 3.0]);
        let x = V3([q, q, 0.0]);
        let y = V3([-q, q, 0.0]);
        let z = V3([0.0, 0.0, 1.0]);
        let point = origin
            .add(x.scale(1.6))
            .add(y.scale(-2.4))
            .add(z.scale(19.0));
        close(
            snap(point, origin, x, y, z, 1.0).unwrap(),
            origin.add(x.scale(2.0)).add(y.scale(-2.0)).0,
        );
    }

    #[test]
    fn three_dimensional_snap_preserves_nonzero_depth_on_the_native_lattice() {
        let origin = V3([10.0, -4.0, 3.0]);
        close(
            snap_3d(V3([11.2, -6.6, 5.6]), origin, TOP.0, TOP.1, TOP.2, 1.0).unwrap(),
            [11.0, -7.0, 6.0],
        );
    }

    #[test]
    fn negative_values_and_half_ties_are_symmetric_away_from_zero() {
        let origin = V3([0.0, 0.0, 0.0]);
        close(
            snap(V3([-1.49, -1.51, 4.0]), origin, TOP.0, TOP.1, TOP.2, 1.0).unwrap(),
            [-1.0, -2.0, 0.0],
        );
        close(
            snap(V3([0.5, -0.5, 4.0]), origin, TOP.0, TOP.1, TOP.2, 1.0).unwrap(),
            [1.0, -1.0, 0.0],
        );
    }

    #[test]
    fn invalid_frame_spacing_nonfinite_and_null_leave_output_untouched() {
        let point = [1.0, 2.0, 3.0];
        let origin = [0.0, 0.0, 0.0];
        let good_x = [1.0, 0.0, 0.0];
        let good_y = [0.0, 1.0, 0.0];
        let good_z = [0.0, 0.0, 1.0];
        let bad_cases = [
            ([f64::NAN, 0.0, 0.0], good_y, good_z, 1.0),
            ([1.0 + 2.0e-12, 0.0, 0.0], good_y, good_z, 1.0),
            (good_x, [1.0e-10, 1.0, 0.0], good_z, 1.0),
            (good_x, good_y, [0.0, 0.0, -1.0], 1.0),
            (good_x, good_y, good_z, 0.0),
            (good_x, good_y, good_z, -1.0),
            (good_x, good_y, good_z, f64::INFINITY),
        ];
        for (x, y, z, spacing) in bad_cases {
            let mut output = [91.0, 92.0, 93.0];
            let status = unsafe {
                narwhal_pure_core_grid_snap(
                    point.as_ptr(),
                    origin.as_ptr(),
                    x.as_ptr(),
                    y.as_ptr(),
                    z.as_ptr(),
                    spacing,
                    output.as_mut_ptr(),
                )
            };
            assert_ne!(status, OK);
            assert_eq!(output, [91.0, 92.0, 93.0]);
        }

        for bad_point in [
            [f64::NAN, 2.0, 3.0],
            [1.0, f64::INFINITY, 3.0],
            [f64::MAX, -f64::MAX, 0.0],
        ] {
            let mut output = [91.0, 92.0, 93.0];
            let status = unsafe {
                narwhal_pure_core_grid_snap(
                    bad_point.as_ptr(),
                    origin.as_ptr(),
                    good_x.as_ptr(),
                    good_y.as_ptr(),
                    good_z.as_ptr(),
                    0.1,
                    output.as_mut_ptr(),
                )
            };
            assert_ne!(status, OK);
            assert_eq!(output, [91.0, 92.0, 93.0]);
        }

        let bad_origin = [0.0, f64::NEG_INFINITY, 0.0];
        let mut output = [91.0, 92.0, 93.0];
        let status = unsafe {
            narwhal_pure_core_grid_snap(
                point.as_ptr(),
                bad_origin.as_ptr(),
                good_x.as_ptr(),
                good_y.as_ptr(),
                good_z.as_ptr(),
                1.0,
                output.as_mut_ptr(),
            )
        };
        assert_eq!(status, ERR_INPUT);
        assert_eq!(output, [91.0, 92.0, 93.0]);

        let status = unsafe {
            narwhal_pure_core_grid_snap(
                std::ptr::null(),
                origin.as_ptr(),
                good_x.as_ptr(),
                good_y.as_ptr(),
                good_z.as_ptr(),
                1.0,
                output.as_mut_ptr(),
            )
        };
        assert_eq!(status, ERR_NULL);
        assert_eq!(output, [91.0, 92.0, 93.0]);
    }

    const TEST_09_CANARY: [f64; 3] = [91.0, 92.0, 93.0];
    const TEST_09_VALID_2D_SCHEMA: &str = "gridsnap_2d_v1:name,point,origin,x,y,z,spacing,expected";
    const TEST_09_VALID_2D_COUNT: usize = 6;
    const TEST_09_VALID_2D_HASH: u64 = 0x5044_a784_a0dd_c649;

    const TEST_09_INVALID_SCHEMA: &str = "gridsnap_invalid_v1:name,point,origin,x,y,z,spacing";
    const TEST_09_INVALID_COUNT: usize = 6;
    const TEST_09_INVALID_HASH: u64 = 0x9e9f_3427_c731_b508;

    const TEST_09_VALID_3D_SCHEMA: &str =
        "gridsnap_3d_v1:name,point,origin,x,y,z,spacing,expected,expected_local_uvw";
    const TEST_09_VALID_3D_COUNT: usize = 1;
    const TEST_09_VALID_3D_HASH: u64 = 0x55cb_ff46_f117_2689;

    #[derive(Clone, Copy)]
    struct Test09Valid2dCase {
        name: &'static str,
        point: [f64; 3],
        origin: [f64; 3],
        x_axis: [f64; 3],
        y_axis: [f64; 3],
        z_axis: [f64; 3],
        spacing: f64,
        expected: [f64; 3],
    }

    #[derive(Clone, Copy)]
    struct Test09InvalidCase {
        name: &'static str,
        point: [f64; 3],
        origin: [f64; 3],
        x_axis: [f64; 3],
        y_axis: [f64; 3],
        z_axis: [f64; 3],
        spacing: f64,
    }

    #[derive(Clone, Copy)]
    struct Test09Valid3dCase {
        name: &'static str,
        point: [f64; 3],
        origin: [f64; 3],
        x_axis: [f64; 3],
        y_axis: [f64; 3],
        z_axis: [f64; 3],
        spacing: f64,
        expected: [f64; 3],
        expected_local_uvw: [f64; 3],
    }

    fn test_09_fnv_bytes(mut h: u64, bytes: &[u8]) -> u64 {
        for &byte in bytes {
            h ^= u64::from(byte);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    fn test_09_fnv_str(h: u64, text: &str) -> u64 {
        let bytes = text.as_bytes();
        let h = test_09_fnv_bytes(h, &(bytes.len() as u64).to_le_bytes());
        test_09_fnv_bytes(h, bytes)
    }

    fn test_09_fnv_f64(h: u64, value: f64) -> u64 {
        let bits = if value.is_nan() {
            0x7ff8_0000_0000_0000_u64
        } else {
            value.to_bits()
        };
        test_09_fnv_bytes(h, &bits.to_le_bytes())
    }

    fn test_09_hash_valid_2d(schema: &str, cases: &[Test09Valid2dCase]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        h = test_09_fnv_str(h, schema);
        h = test_09_fnv_bytes(h, &(cases.len() as u64).to_le_bytes());
        for case in cases {
            h = test_09_fnv_str(h, case.name);
            for vec in [
                case.point,
                case.origin,
                case.x_axis,
                case.y_axis,
                case.z_axis,
            ] {
                for v in vec {
                    h = test_09_fnv_f64(h, v);
                }
            }
            h = test_09_fnv_f64(h, case.spacing);
            for v in case.expected {
                h = test_09_fnv_f64(h, v);
            }
        }
        h
    }

    fn test_09_hash_invalid(schema: &str, cases: &[Test09InvalidCase]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        h = test_09_fnv_str(h, schema);
        h = test_09_fnv_bytes(h, &(cases.len() as u64).to_le_bytes());
        for case in cases {
            h = test_09_fnv_str(h, case.name);
            for vec in [
                case.point,
                case.origin,
                case.x_axis,
                case.y_axis,
                case.z_axis,
            ] {
                for v in vec {
                    h = test_09_fnv_f64(h, v);
                }
            }
            h = test_09_fnv_f64(h, case.spacing);
        }
        h
    }

    fn test_09_hash_valid_3d(schema: &str, cases: &[Test09Valid3dCase]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        h = test_09_fnv_str(h, schema);
        h = test_09_fnv_bytes(h, &(cases.len() as u64).to_le_bytes());
        for case in cases {
            h = test_09_fnv_str(h, case.name);
            for vec in [
                case.point,
                case.origin,
                case.x_axis,
                case.y_axis,
                case.z_axis,
            ] {
                for v in vec {
                    h = test_09_fnv_f64(h, v);
                }
            }
            h = test_09_fnv_f64(h, case.spacing);
            for v in case.expected {
                h = test_09_fnv_f64(h, v);
            }
            for v in case.expected_local_uvw {
                h = test_09_fnv_f64(h, v);
            }
        }
        h
    }

    fn test_09_valid_2d_cases() -> [Test09Valid2dCase; TEST_09_VALID_2D_COUNT] {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let origin = [10.0, -4.0, 3.0];
        let rot_x = [q, q, 0.0];
        let rot_y = [-q, q, 0.0];
        let rot_z = [0.0, 0.0, 1.0];
        let rot_point = [
            origin[0] + 1.6 * rot_x[0] - 2.4 * rot_y[0] + 19.0 * rot_z[0],
            origin[1] + 1.6 * rot_x[1] - 2.4 * rot_y[1] + 19.0 * rot_z[1],
            origin[2] + 1.6 * rot_x[2] - 2.4 * rot_y[2] + 19.0 * rot_z[2],
        ];
        let rot_expected = [
            origin[0] + 2.0 * rot_x[0] - 2.0 * rot_y[0],
            origin[1] + 2.0 * rot_x[1] - 2.0 * rot_y[1],
            origin[2] + 2.0 * rot_x[2] - 2.0 * rot_y[2],
        ];
        [
            Test09Valid2dCase {
                name: "Top",
                point: [1.2, -2.6, 9.0],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                spacing: 1.0,
                expected: [1.0, -3.0, 0.0],
            },
            Test09Valid2dCase {
                name: "Front",
                point: [1.2, 9.0, -2.6],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 0.0, 1.0],
                z_axis: [0.0, -1.0, 0.0],
                spacing: 1.0,
                expected: [1.0, 0.0, -3.0],
            },
            Test09Valid2dCase {
                name: "Right",
                point: [9.0, 1.2, -2.6],
                origin: [0.0, 0.0, 0.0],
                x_axis: [0.0, 1.0, 0.0],
                y_axis: [0.0, 0.0, 1.0],
                z_axis: [1.0, 0.0, 0.0],
                spacing: 1.0,
                expected: [0.0, 1.0, -3.0],
            },
            Test09Valid2dCase {
                name: "moved/rotated CPlane",
                point: rot_point,
                origin,
                x_axis: rot_x,
                y_axis: rot_y,
                z_axis: rot_z,
                spacing: 1.0,
                expected: rot_expected,
            },
            Test09Valid2dCase {
                name: "negative coordinates",
                point: [-1.49, -1.51, 8.0],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                spacing: 1.0,
                expected: [-1.0, -2.0, 0.0],
            },
            Test09Valid2dCase {
                name: "OURS symmetric half ties",
                point: [0.5, -0.5, 8.0],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                spacing: 1.0,
                expected: [1.0, -1.0, 0.0],
            },
        ]
    }

    fn test_09_invalid_cases() -> [Test09InvalidCase; TEST_09_INVALID_COUNT] {
        [
            Test09InvalidCase {
                name: "nan_point",
                point: [f64::NAN, 2.0, 3.0],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                spacing: 1.0,
            },
            Test09InvalidCase {
                name: "non_unit_x",
                point: [1.0, 2.0, 3.0],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0 + 2.0e-12, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                spacing: 1.0,
            },
            Test09InvalidCase {
                name: "non_orthogonal_y",
                point: [1.0, 2.0, 3.0],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [1.0e-10, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                spacing: 1.0,
            },
            Test09InvalidCase {
                name: "left_handed_z",
                point: [1.0, 2.0, 3.0],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, -1.0],
                spacing: 1.0,
            },
            Test09InvalidCase {
                name: "zero_spacing",
                point: [1.0, 2.0, 3.0],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                spacing: 0.0,
            },
            Test09InvalidCase {
                name: "inf_spacing",
                point: [1.0, 2.0, 3.0],
                origin: [0.0, 0.0, 0.0],
                x_axis: [1.0, 0.0, 0.0],
                y_axis: [0.0, 1.0, 0.0],
                z_axis: [0.0, 0.0, 1.0],
                spacing: f64::INFINITY,
            },
        ]
    }

    fn test_09_valid_3d_cases() -> [Test09Valid3dCase; TEST_09_VALID_3D_COUNT] {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let origin = [10.0, -4.0, 3.0];
        let rot_x = [q, q, 0.0];
        let rot_y = [-q, q, 0.0];
        let rot_z = [0.0, 0.0, 1.0];
        let point_3d = [
            origin[0] + 1.2 * rot_x[0] - 2.6 * rot_y[0] + 2.6 * rot_z[0],
            origin[1] + 1.2 * rot_x[1] - 2.6 * rot_y[1] + 2.6 * rot_z[1],
            origin[2] + 1.2 * rot_x[2] - 2.6 * rot_y[2] + 2.6 * rot_z[2],
        ];
        let expected_3d = [
            origin[0] + 1.0 * rot_x[0] - 3.0 * rot_y[0] + 3.0 * rot_z[0],
            origin[1] + 1.0 * rot_x[1] - 3.0 * rot_y[1] + 3.0 * rot_z[1],
            origin[2] + 1.0 * rot_x[2] - 3.0 * rot_y[2] + 3.0 * rot_z[2],
        ];
        [Test09Valid3dCase {
            name: "moved/rotated 3-D",
            point: point_3d,
            origin,
            x_axis: rot_x,
            y_axis: rot_y,
            z_axis: rot_z,
            spacing: 1.0,
            expected: expected_3d,
            expected_local_uvw: [1.0, -3.0, 3.0],
        }]
    }

    #[test]
    fn test_09_fixture_pins_reject_truncation_and_edits() {
        let valid_2d = test_09_valid_2d_cases();
        assert_eq!(valid_2d.len(), TEST_09_VALID_2D_COUNT);
        assert_eq!(
            test_09_hash_valid_2d(TEST_09_VALID_2D_SCHEMA, &valid_2d),
            TEST_09_VALID_2D_HASH
        );
        assert_ne!(
            test_09_hash_valid_2d(TEST_09_VALID_2D_SCHEMA, &valid_2d[..valid_2d.len() - 1]),
            TEST_09_VALID_2D_HASH
        );
        let mut edited_2d = valid_2d;
        edited_2d[0].expected[2] = 9.0;
        assert_ne!(
            test_09_hash_valid_2d(TEST_09_VALID_2D_SCHEMA, &edited_2d),
            TEST_09_VALID_2D_HASH
        );

        let invalid = test_09_invalid_cases();
        assert_eq!(invalid.len(), TEST_09_INVALID_COUNT);
        assert_eq!(
            test_09_hash_invalid(TEST_09_INVALID_SCHEMA, &invalid),
            TEST_09_INVALID_HASH
        );
        assert_ne!(
            test_09_hash_invalid(TEST_09_INVALID_SCHEMA, &invalid[..invalid.len() - 1]),
            TEST_09_INVALID_HASH
        );
        let mut edited_invalid = invalid;
        edited_invalid[4].spacing = 1.0;
        assert_ne!(
            test_09_hash_invalid(TEST_09_INVALID_SCHEMA, &edited_invalid),
            TEST_09_INVALID_HASH
        );

        let valid_3d = test_09_valid_3d_cases();
        assert_eq!(valid_3d.len(), TEST_09_VALID_3D_COUNT);
        assert_eq!(
            test_09_hash_valid_3d(TEST_09_VALID_3D_SCHEMA, &valid_3d),
            TEST_09_VALID_3D_HASH
        );
        assert_ne!(
            test_09_hash_valid_3d(TEST_09_VALID_3D_SCHEMA, &[]),
            TEST_09_VALID_3D_HASH
        );
        let mut edited_3d = valid_3d;
        edited_3d[0].expected_local_uvw[2] = 0.0;
        assert_ne!(
            test_09_hash_valid_3d(TEST_09_VALID_3D_SCHEMA, &edited_3d),
            TEST_09_VALID_3D_HASH
        );
    }

    #[test]
    fn test_09_cplane_2d_c_abi_literals_and_local_w_zero() {
        let cases = test_09_valid_2d_cases();
        assert_eq!(cases.len(), TEST_09_VALID_2D_COUNT);
        assert_eq!(
            test_09_hash_valid_2d(TEST_09_VALID_2D_SCHEMA, &cases),
            TEST_09_VALID_2D_HASH
        );

        let mut checked = 0usize;
        for case in &cases {
            let mut output = TEST_09_CANARY;
            let status = unsafe {
                narwhal_pure_core_grid_snap(
                    case.point.as_ptr(),
                    case.origin.as_ptr(),
                    case.x_axis.as_ptr(),
                    case.y_axis.as_ptr(),
                    case.z_axis.as_ptr(),
                    case.spacing,
                    output.as_mut_ptr(),
                )
            };
            assert_eq!(status, OK, "case `{}` rejected", case.name);
            close(V3(output), case.expected);
            let local_w = V3(output).sub(V3(case.origin)).dot(V3(case.z_axis));
            assert!(
                local_w.abs() <= 1.0e-15,
                "case `{}` left nonzero local W = {local_w}",
                case.name
            );
            checked += 1;
        }
        assert_eq!(checked, TEST_09_VALID_2D_COUNT);

        // Explicit literal verification for Top, Front, and Right outputs.
        let mut top_out = TEST_09_CANARY;
        let top = cases[0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_grid_snap(
                    top.point.as_ptr(),
                    top.origin.as_ptr(),
                    top.x_axis.as_ptr(),
                    top.y_axis.as_ptr(),
                    top.z_axis.as_ptr(),
                    top.spacing,
                    top_out.as_mut_ptr(),
                )
            },
            OK
        );
        assert_eq!(top_out, [1.0, -3.0, 0.0]);
    }

    #[test]
    fn test_09_moved_rotated_3d_c_abi_preserves_rounded_local_w() {
        let cases = test_09_valid_3d_cases();
        assert_eq!(cases.len(), TEST_09_VALID_3D_COUNT);
        assert_eq!(
            test_09_hash_valid_3d(TEST_09_VALID_3D_SCHEMA, &cases),
            TEST_09_VALID_3D_HASH
        );

        for case in &cases {
            let mut output = TEST_09_CANARY;
            let status = unsafe {
                narwhal_pure_core_grid_snap_3d(
                    case.point.as_ptr(),
                    case.origin.as_ptr(),
                    case.x_axis.as_ptr(),
                    case.y_axis.as_ptr(),
                    case.z_axis.as_ptr(),
                    case.spacing,
                    output.as_mut_ptr(),
                )
            };
            assert_eq!(status, OK, "case `{}` rejected", case.name);
            close(V3(output), case.expected);

            let rel = V3(output).sub(V3(case.origin));
            let local = [
                rel.dot(V3(case.x_axis)),
                rel.dot(V3(case.y_axis)),
                rel.dot(V3(case.z_axis)),
            ];
            close(V3(local), case.expected_local_uvw);
            assert!(
                local[2].abs() > 0.0,
                "3-D snap flattened local W for `{}`",
                case.name
            );
        }
    }

    #[test]
    fn test_09_invalid_inputs_leave_canary_untouched_for_2d_and_3d_c_abi() {
        let cases = test_09_invalid_cases();
        assert_eq!(cases.len(), TEST_09_INVALID_COUNT);
        assert_eq!(
            test_09_hash_invalid(TEST_09_INVALID_SCHEMA, &cases),
            TEST_09_INVALID_HASH
        );

        let canary_bits = TEST_09_CANARY.map(f64::to_bits);
        let mut checked = 0usize;
        for case in &cases {
            let mut out_2d = TEST_09_CANARY;
            let status_2d = unsafe {
                narwhal_pure_core_grid_snap(
                    case.point.as_ptr(),
                    case.origin.as_ptr(),
                    case.x_axis.as_ptr(),
                    case.y_axis.as_ptr(),
                    case.z_axis.as_ptr(),
                    case.spacing,
                    out_2d.as_mut_ptr(),
                )
            };
            assert_eq!(status_2d, ERR_INPUT, "2-D case `{}` accepted", case.name);
            assert_eq!(
                out_2d.map(f64::to_bits),
                canary_bits,
                "2-D case `{}` mutated caller canary",
                case.name
            );

            let mut out_3d = TEST_09_CANARY;
            let status_3d = unsafe {
                narwhal_pure_core_grid_snap_3d(
                    case.point.as_ptr(),
                    case.origin.as_ptr(),
                    case.x_axis.as_ptr(),
                    case.y_axis.as_ptr(),
                    case.z_axis.as_ptr(),
                    case.spacing,
                    out_3d.as_mut_ptr(),
                )
            };
            assert_eq!(status_3d, ERR_INPUT, "3-D case `{}` accepted", case.name);
            assert_eq!(
                out_3d.map(f64::to_bits),
                canary_bits,
                "3-D case `{}` mutated caller canary",
                case.name
            );
            checked += 1;
        }
        assert_eq!(checked, TEST_09_INVALID_COUNT);
    }
}
