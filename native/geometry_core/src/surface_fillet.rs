//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: FilletSrf (#1588) between two one-face surfaces of any kind, exactly through
//! OCCT's rolling-ball fillet (`cpp/surface_fillet.inc`): the General Fuse splits each
//! surface along their exact intersection, the picked pieces form one shell, and
//! `BRepFilletAPI_MakeFillet` builds the blend (analytic where ChFi3d can: a CYLINDER
//! between planes, a TORUS between a plane and a cylinder normal to it). Never facets.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_surface_fillet(
        a: *const u8,
        a_length: usize,
        b: *const u8,
        b_length: usize,
        picks: *const f64,
        radius: f64,
        flags: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        reason: *mut i32,
    ) -> i32;
    fn narwhal_occt_adapter_surface_fillet_variable(
        a: *const u8,
        a_length: usize,
        b: *const u8,
        b_length: usize,
        picks: *const f64,
        radii: *const f64,
        count: usize,
        flags: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        reason: *mut i32,
    ) -> i32;
}

/// The most radii a variable fillet takes (evenly spaced handles along the edge).
pub const MAX_FILLET_RADII: usize = 64;

/// `flags` bit: trim the inputs back to the fillet (output `[first, second, fillet]`).
pub const FILLET_TRIM: u32 = 1;
/// `flags` bit: the trimmed inputs and the fillet as ONE polysurface (output `[shell]`).
pub const FILLET_JOIN: u32 = 2;
/// `flags` bit: Extend -- the fillet runs along the LONGER input's edge (the shorter
/// input is enlarged within its own exact surface for the blend, then cut back).
pub const FILLET_EXTEND: u32 = 4;
/// `flags` bit (variable fillet only): `radii` holds `count` positions along the edge --
/// fractions of its parameter range from the end nearer the first pick, 0 first, 1 last,
/// strictly increasing (VariableFilletSrf handles moved or added, B38.36) -- then the
/// `count` radii. Without it the radii are evenly spaced.
pub const FILLET_AT: u32 = 8;

/// The fillet of radius `radius` between the one-face surfaces `a` and `b` (BinTools),
/// keeping each on the side of its pick (`picks`: 6 doubles, the first surface's then the
/// second's). Output: a BinTools compound at `format` (1..=4), see `FILLET_TRIM` and
/// `FILLET_JOIN`; without either, `[fillet]`. A refusal is `ERROR_POLICY_REFUSED` with
/// `*reason` 11/12 (the first/second is not one face), 3 (the surfaces do not meet) or 4
/// (the fillet failed: the radius is too large for the corner, or tangent surfaces), 13
/// (Extend: a surface kind that cannot be enlarged exactly) or 14 (Extend: the enlarged
/// input could not be cut back to the original).
/// Two-pass buffer contract as `surface_split_v1`.
/// # Safety
/// `a`/`b` readable for their lengths, `picks` readable for 6 doubles, `reason` writable,
/// `output` writable for `capacity` bytes; spans must not overlap.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_surface_fillet_v1(
    a: *const u8,
    a_length: usize,
    b: *const u8,
    b_length: usize,
    picks: *const f64,
    radius: f64,
    flags: u32,
    format: u32,
    output: *mut u8,
    capacity: usize,
    reason: *mut i32,
) -> i64 {
    if a_length == 0
        || b_length == 0
        || a_length > MAX_BUFFER_BYTES
        || b_length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(a, a_length)
        || !span_metadata_is_valid(b, b_length)
        || !span_metadata_is_valid(picks, 6)
        || !span_metadata_is_valid(reason, 1)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(a, a_length, output, capacity)
        || spans_overlap(b, b_length, output, capacity)
        || !(1..=4).contains(&format)
        || flags > (FILLET_TRIM | FILLET_JOIN | FILLET_EXTEND)
        || !(radius.is_finite() && radius > 0.0)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    if (0..6).any(|k| !unsafe { *picks.add(k) }.is_finite()) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_surface_fillet(
                a,
                a_length,
                b,
                b_length,
                picks,
                radius,
                flags,
                format,
                output,
                capacity,
                &mut required,
                reason,
            )
        };
        if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
            if required > MAX_BUFFER_BYTES {
                ERROR_LIMIT_EXCEEDED
            } else {
                required as i64
            }
        } else if status == ADAPTER_BUFFER_TOO_SMALL {
            ERROR_BUFFER_TOO_SMALL
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// VariableFilletSrf (#1716): an EVOLVING rolling-ball fillet between the one-face
/// surfaces `a` and `b`, as [`narwhal_geometry_core_surface_fillet_v1`] but with `count`
/// (2..=[`MAX_FILLET_RADII`]) positive `radii` at evenly spaced points along the ONE shared
/// edge, the first at the end nearer the first pick (OCCT `BRepFilletAPI_MakeFillet::
/// SetRadius` radius law; exact to OCCT tolerance, never facets). Extra refusals: `*reason`
/// 15 (the surfaces meet along more than one edge) and 16 (`FILLET_EXTEND` with a variable
/// radius: not implemented yet).
/// # Safety
/// As [`narwhal_geometry_core_surface_fillet_v1`]; `radii` readable for `count` doubles.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_surface_fillet_variable_v1(
    a: *const u8,
    a_length: usize,
    b: *const u8,
    b_length: usize,
    picks: *const f64,
    radii: *const f64,
    count: usize,
    flags: u32,
    format: u32,
    output: *mut u8,
    capacity: usize,
    reason: *mut i32,
) -> i64 {
    if a_length == 0
        || b_length == 0
        || a_length > MAX_BUFFER_BYTES
        || b_length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !(2..=MAX_FILLET_RADII).contains(&count)
        || !span_metadata_is_valid(a, a_length)
        || !span_metadata_is_valid(b, b_length)
        || !span_metadata_is_valid(picks, 6)
        || !span_metadata_is_valid(radii, count * if flags & FILLET_AT != 0 { 2 } else { 1 })
        || !span_metadata_is_valid(reason, 1)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(a, a_length, output, capacity)
        || spans_overlap(b, b_length, output, capacity)
        || !(1..=4).contains(&format)
        || flags > (FILLET_TRIM | FILLET_JOIN | FILLET_EXTEND | FILLET_AT)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let at = flags & FILLET_AT != 0;
    let r0 = if at { count } else { 0 };
    if (0..6).any(|k| !unsafe { *picks.add(k) }.is_finite())
        || (0..count).any(|k| {
            let r = unsafe { *radii.add(r0 + k) };
            !(r.is_finite() && r > 0.0)
        })
        || (at
            && (unsafe { *radii } != 0.0
                || unsafe { *radii.add(count - 1) } != 1.0
                || (1..count).any(|k| unsafe { *radii.add(k) <= *radii.add(k - 1) })))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_surface_fillet_variable(
                a,
                a_length,
                b,
                b_length,
                picks,
                radii,
                count,
                flags,
                format,
                output,
                capacity,
                &mut required,
                reason,
            )
        };
        if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
            if required > MAX_BUFFER_BYTES {
                ERROR_LIMIT_EXCEEDED
            } else {
                required as i64
            }
        } else if status == ADAPTER_BUFFER_TOO_SMALL {
            ERROR_BUFFER_TOO_SMALL
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipe::replay_recipe;

    fn call(a: &str, b: &str, picks: [f64; 6], radius: f64, flags: u32) -> (i64, i32) {
        let a = replay_recipe(a.as_bytes(), 0).unwrap();
        let b = replay_recipe(b.as_bytes(), 0).unwrap();
        let mut reason = 0;
        let n = unsafe {
            narwhal_geometry_core_surface_fillet_v1(
                a.as_ptr(),
                a.len(),
                b.as_ptr(),
                b.len(),
                picks.as_ptr(),
                radius,
                flags,
                4,
                std::ptr::null_mut(),
                0,
                &mut reason,
            )
        };
        (n, reason)
    }
    const FLOOR: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[10,0,0],[10,10,0],[0,10,0],[0,0,0]]}]]}"#;
    const WALL: &str = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,10,0],[0,10,10],[0,0,10],[0,0,0]]}]]}"#;

    #[test]
    fn two_planes_fillet() {
        let (n, r) = call(FLOOR, WALL, [5., 5., 0., 0., 5., 5.], 2.0, FILLET_TRIM);
        assert!(n > 0, "{n} reason {r}");
    }

    #[test]
    fn plane_and_cylinder_fillet() {
        let floor = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[-10,-10,0],[10,-10,0],[10,10,0],[-10,10,0],[-10,-10,0]]}]]}"#;
        let mut got = Vec::new();
        for index in 1..4 {
            let wall = format!(
                r#"{{"kind":"face","index":{index},"a":{{"kind":"cylinder","radius":3,"height":15,"xform":[1,0,0,0,0,1,0,0,0,0,1,-5,0,0,0,1]}}}}"#
            );
            got.push(call(
                floor,
                &wall,
                [8., 8., 0., 0., 3., 6.],
                1.0,
                FILLET_TRIM,
            ));
        }
        assert!(got.iter().any(|(n, _)| *n > 0), "{got:?}");
        let (n, r) = call(FLOOR, WALL, [5., 5., 0., 0., 5., 5.], 2.0, FILLET_JOIN);
        assert!(n > 0, "join {n} reason {r}");
    }

    #[test]
    fn extend_accepts_unequal_planes() {
        let short = r#"{"kind":"planar_face","loops":[[{"ctype":"polyline","points":[[0,0,0],[0,5,0],[0,5,10],[0,0,10],[0,0,0]]}]]}"#;
        for flags in [
            FILLET_EXTEND,
            FILLET_EXTEND | FILLET_TRIM,
            FILLET_EXTEND | FILLET_JOIN,
        ] {
            let (n, r) = call(FLOOR, short, [5., 5., 0., 0., 2., 5.], 2.0, flags);
            assert!(n > 0, "flags {flags}: {n} reason {r}");
        }
    }

    #[test]
    fn variable_fillet_builds_and_refuses_bad_radii() {
        let a = replay_recipe(FLOOR.as_bytes(), 0).unwrap();
        let b = replay_recipe(WALL.as_bytes(), 0).unwrap();
        let run = |radii: &[f64], flags: u32| {
            let mut reason = 0;
            let picks = [5., 1., 0., 0., 1., 5.];
            let n = unsafe {
                narwhal_geometry_core_surface_fillet_variable_v1(
                    a.as_ptr(),
                    a.len(),
                    b.as_ptr(),
                    b.len(),
                    picks.as_ptr(),
                    radii.as_ptr(),
                    if flags & FILLET_AT != 0 {
                        radii.len() / 2
                    } else {
                        radii.len()
                    },
                    flags,
                    4,
                    std::ptr::null_mut(),
                    0,
                    &mut reason,
                )
            };
            (n, reason)
        };
        let (n, r) = run(&[1.0, 3.0], FILLET_TRIM);
        assert!(n > 0, "{n} reason {r}");
        assert_eq!(run(&[1.0, -3.0], FILLET_TRIM).0, ERROR_INVALID_ARGUMENT);
        assert_eq!(run(&[1.0], FILLET_TRIM).0, ERROR_INVALID_ARGUMENT);
        assert_eq!(run(&[1.0, 3.0], FILLET_EXTEND), (ERROR_POLICY_REFUSED, 16));
        // FILLET_AT: positions 0, 0.25, 1 then radii 1, 3, 1 builds; positions that are not
        // 0 .. 1 strictly increasing are refused.
        let (n, r) = run(&[0.0, 0.25, 1.0, 1.0, 3.0, 1.0], FILLET_TRIM | FILLET_AT);
        assert!(n > 0, "{n} reason {r}");
        let bad = run(&[0.0, 0.5, 0.5, 1.0, 3.0, 1.0], FILLET_TRIM | FILLET_AT);
        assert_eq!(bad.0, ERROR_INVALID_ARGUMENT);
        let bad = run(&[0.1, 0.5, 1.0, 1.0, 3.0, 1.0], FILLET_TRIM | FILLET_AT);
        assert_eq!(bad.0, ERROR_INVALID_ARGUMENT);
    }
}
