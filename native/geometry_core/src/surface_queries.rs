//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: two exact surface queries (`cpp/surface_queries.inc`): the wall thickness of a
//! closed solid along rays into it (ThicknessAnalysis) and the centre of the sphere of a
//! radius tangent to three faces (SphereTangentToThreeSurfaces). Both read the exact
//! faces, never a display mesh; what has no answer is refused with a reason.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_wall_thickness(
        data: *const u8,
        length: usize,
        points: *const f64,
        directions: *const f64,
        count: usize,
        out: *mut f64,
        reason: *mut i32,
    ) -> i32;
    fn narwhal_occt_adapter_ray_hits(
        data: *const u8,
        length: usize,
        points: *const f64,
        directions: *const f64,
        count: usize,
        skip: f64,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_sphere_tangent(
        shapes: *const u8,
        lengths: *const usize,
        picks: *const f64,
        radius: f64,
        out: *mut f64,
        reason: *mut i32,
    ) -> i32;
}

/// Wall thickness refusal: not one closed solid.
pub const REASON_NOT_SOLID: i32 = 1;
/// Sphere refusals: the tangent planes meet in no point (parallel faces).
pub const REASON_NO_MEETING: i32 = 2;
/// No convergence near the picks.
pub const REASON_NO_CONVERGENCE: i32 = 3;
/// A tangent point lies off its trimmed face.
pub const REASON_OFF_FACE: i32 = 4;
/// No face near a pick.
pub const REASON_NO_FACE: i32 = 5;

/// `out[i]`: the distance from point `i` (`points`, xyz triples, on the solid's boundary)
/// along direction `i` to where the ray next meets the boundary of the closed solid `data`
/// (BinTools); +inf where it meets nothing. Returns 0 or an error code (`*reason` set with
/// `ERROR_POLICY_REFUSED`); `out` is only written on success.
/// # Safety
/// `data` readable for `length` bytes, `points` and `directions` for `3 * count` f64s,
/// `out` writable for `count` f64s, `reason` writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_wall_thickness_v1(
    data: *const u8,
    length: usize,
    points: *const f64,
    directions: *const f64,
    count: usize,
    out: *mut f64,
    reason: *mut i32,
) -> i32 {
    if length == 0 || length > MAX_BUFFER_BYTES || count > exact_conversion::MAX_DISTANCE_POINTS {
        return ERROR_LIMIT_EXCEEDED as i32;
    }
    if !span_metadata_is_valid(data, length)
        || reason.is_null()
        || (count != 0
            && (!span_metadata_is_valid(points, 3 * count)
                || !span_metadata_is_valid(directions, 3 * count)
                || !span_metadata_is_valid(out.cast_const(), count)))
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut values = vec![0f64; count];
        let status = unsafe {
            narwhal_occt_adapter_wall_thickness(
                data,
                length,
                points,
                directions,
                count,
                values.as_mut_ptr(),
                reason,
            )
        };
        if status == ADAPTER_OK {
            unsafe { ptr::copy_nonoverlapping(values.as_ptr(), out, count) };
            0
        } else {
            adapter_error(status) as i32
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE as i32)
}

/// Values per ray written by [`narwhal_geometry_core_ray_hits_v1`].
pub const RAY_HIT_VALUES: usize = 7;

/// Bounce: for ray `i` (`points` and `directions`, xyz triples) the nearest place farther
/// than `skip` along it where it meets an exact face of `data` (BinTools; open surfaces
/// too): `out[7i..7i+7]` = distance, point, unit face normal there; distance +inf where it
/// meets nothing. Returns 0 or an error code; `out` is only written on success.
/// # Safety
/// `data` readable for `length` bytes, `points` and `directions` for `3 * count` f64s,
/// `out` writable for `7 * count` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_ray_hits_v1(
    data: *const u8,
    length: usize,
    points: *const f64,
    directions: *const f64,
    count: usize,
    skip: f64,
    out: *mut f64,
) -> i32 {
    if length == 0 || length > MAX_BUFFER_BYTES || count > exact_conversion::MAX_DISTANCE_POINTS {
        return ERROR_LIMIT_EXCEEDED as i32;
    }
    let skip_ok = skip.is_finite() && skip >= 0.0;
    if !span_metadata_is_valid(data, length)
        || !skip_ok
        || (count != 0
            && (!span_metadata_is_valid(points, 3 * count)
                || !span_metadata_is_valid(directions, 3 * count)
                || !span_metadata_is_valid(out.cast_const(), RAY_HIT_VALUES * count)))
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut values = vec![0f64; RAY_HIT_VALUES * count];
        let status = unsafe {
            narwhal_occt_adapter_ray_hits(
                data,
                length,
                points,
                directions,
                count,
                skip,
                values.as_mut_ptr(),
            )
        };
        if status == ADAPTER_OK {
            unsafe { ptr::copy_nonoverlapping(values.as_ptr(), out, values.len()) };
            0
        } else {
            adapter_error(status) as i32
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE as i32)
}

/// The sphere of `radius` tangent to three faces: shape `k` (BinTools) is `lengths[k]`
/// bytes of `shapes`, one after the other, and its face nearest pick `k` (`picks`, three
/// xyz triples) is used. `out` (12 f64s): the centre, then the three tangent points.
/// Returns 0 or an error code (`*reason` set with `ERROR_POLICY_REFUSED`).
/// # Safety
/// `lengths` readable for 3 entries, `shapes` for their sum, `picks` for 9 f64s, `out`
/// writable for 12 f64s, `reason` writable.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_sphere_tangent_v1(
    shapes: *const u8,
    shapes_length: usize,
    lengths: *const usize,
    picks: *const f64,
    radius: f64,
    out: *mut f64,
    reason: *mut i32,
) -> i32 {
    if shapes_length == 0 || shapes_length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED as i32;
    }
    if !span_metadata_is_valid(shapes, shapes_length)
        || reason.is_null()
        || lengths.is_null()
        || !lengths.is_aligned()
        || !span_metadata_is_valid(picks, 9)
        || !span_metadata_is_valid(out.cast_const(), 12)
        || !(radius > 0.0 && radius.is_finite())
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    let lengths = unsafe { std::slice::from_raw_parts(lengths, 3) };
    let total = lengths.iter().try_fold(0usize, |s, l| s.checked_add(*l));
    if total != Some(shapes_length) || lengths.contains(&0) {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut values = [0f64; 12];
        let status = unsafe {
            narwhal_occt_adapter_sphere_tangent(
                shapes,
                lengths.as_ptr(),
                picks,
                radius,
                values.as_mut_ptr(),
                reason,
            )
        };
        if status == ADAPTER_OK {
            unsafe { ptr::copy_nonoverlapping(values.as_ptr(), out, 12) };
            0
        } else {
            adapter_error(status) as i32
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_pass(call: impl Fn(*mut u8, usize) -> i64) -> Vec<u8> {
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        out
    }

    fn replay(recipe: &str) -> Vec<u8> {
        two_pass(|o, c| unsafe {
            crate::recipe::narwhal_geometry_core_recipe_replay_v1(
                recipe.as_ptr(),
                recipe.len(),
                0,
                o,
                c,
                ptr::null_mut(),
                0,
            )
        })
    }

    fn block(d: [f64; 3]) -> Vec<u8> {
        let [x, y, z] = d;
        replay(&format!(
            "{{\"kind\":\"box\",\"dx\":{x},\"dy\":{y},\"dz\":{z},\
             \"xform\":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}}"
        ))
    }

    fn thickness(shape: &[u8], rays: &[([f64; 3], [f64; 3])]) -> Result<Vec<f64>, (i32, i32)> {
        let p: Vec<[f64; 3]> = rays.iter().map(|r| r.0).collect();
        let d: Vec<[f64; 3]> = rays.iter().map(|r| r.1).collect();
        let (mut out, mut reason) = (vec![-1.0; rays.len()], 0);
        let status = unsafe {
            narwhal_geometry_core_wall_thickness_v1(
                shape.as_ptr(),
                shape.len(),
                p.as_ptr().cast(),
                d.as_ptr().cast(),
                rays.len(),
                out.as_mut_ptr(),
                &mut reason,
            )
        };
        if status == 0 {
            Ok(out)
        } else {
            Err((status, reason))
        }
    }

    /// A 10 x 10 x 2 slab: 2 through the top and bottom, 10 across, nothing outwards.
    #[test]
    fn slab_thickness_along_rays() {
        let slab = block([10.0, 10.0, 2.0]);
        let got = thickness(
            &slab,
            &[
                ([5.0, 5.0, 2.0], [0.0, 0.0, -1.0]),
                ([3.0, 7.0, 0.0], [0.0, 0.0, 1.0]),
                ([0.0, 5.0, 1.0], [1.0, 0.0, 0.0]),
                ([5.0, 5.0, 2.0], [0.0, 0.0, 1.0]),
                ([9.0, 9.0, 2.0], [0.0, 0.0, -1.0]),
                // On an edge: the ray runs along the side face and still finds the bottom.
                ([0.0, 5.0, 2.0], [0.0, 0.0, -1.0]),
            ],
        )
        .unwrap();
        for (k, want) in [2.0, 2.0, 10.0].into_iter().enumerate() {
            assert!((got[k] - want).abs() < 1e-9, "{k}: {got:?}");
        }
        assert!(got[3].is_infinite(), "{got:?}");
        assert!((got[4] - 2.0).abs() < 1e-9, "{got:?}");
        assert!((got[5] - 2.0).abs() < 1e-9, "edge: {got:?}");
    }

    /// Rays meet the slab's exact faces (and an open face) with the face normal there.
    #[test]
    fn ray_hits_on_a_slab_and_an_open_face() {
        let hits = |shape: &[u8], rays: &[([f64; 3], [f64; 3])], skip: f64| {
            let p: Vec<[f64; 3]> = rays.iter().map(|r| r.0).collect();
            let d: Vec<[f64; 3]> = rays.iter().map(|r| r.1).collect();
            let mut out = vec![0.0; RAY_HIT_VALUES * rays.len()];
            let status = unsafe {
                narwhal_geometry_core_ray_hits_v1(
                    shape.as_ptr(),
                    shape.len(),
                    p.as_ptr().cast(),
                    d.as_ptr().cast(),
                    rays.len(),
                    skip,
                    out.as_mut_ptr(),
                )
            };
            assert_eq!(status, 0);
            out
        };
        let slab = block([10.0, 10.0, 2.0]);
        let got = hits(
            &slab,
            &[
                ([5.0, 5.0, 7.0], [0.0, 0.0, -1.0]),
                ([5.0, 5.0, 7.0], [0.0, 0.0, 1.0]),
                // From on the top face, past `skip`: the bottom.
                ([5.0, 5.0, 2.0], [0.0, 0.0, -1.0]),
            ],
            1e-9,
        );
        assert!((got[0] - 5.0).abs() < 1e-9, "{got:?}");
        assert!(
            (got[3] - 2.0).abs() < 1e-12 && got[6].abs() > 1.0 - 1e-12,
            "{got:?}"
        );
        assert!(got[7].is_infinite(), "{got:?}");
        assert!((got[14] - 2.0).abs() < 1e-9, "{got:?}");
        let face = two_pass(|o, c| unsafe {
            crate::face_edit::narwhal_geometry_core_face_edit_fixture_v1(1, o, c)
        });
        let got = hits(&face, &[([1.5, 1.5, 3.0], [0.0, 0.0, -1.0])], 1e-9);
        assert!((got[0] - 3.0).abs() < 1e-9, "open face: {got:?}");
    }

    /// An open surface (a holed square) is not a closed solid.
    #[test]
    fn open_shape_is_refused() {
        let face = two_pass(|o, c| unsafe {
            crate::face_edit::narwhal_geometry_core_face_edit_fixture_v1(1, o, c)
        });
        let got = thickness(&face, &[([1.5, 1.5, 0.0], [0.0, 0.0, 1.0])]);
        assert_eq!(got, Err((ERROR_POLICY_REFUSED as i32, REASON_NOT_SOLID)));
    }

    fn sphere(shapes: [&[u8]; 3], picks: [[f64; 3]; 3], r: f64) -> Result<[f64; 12], i32> {
        let lengths = shapes.map(<[u8]>::len);
        let data: Vec<u8> = shapes.concat();
        let (mut out, mut reason) = ([0.0; 12], 0);
        let status = unsafe {
            narwhal_geometry_core_sphere_tangent_v1(
                data.as_ptr(),
                data.len(),
                lengths.as_ptr(),
                picks.as_ptr().cast(),
                r,
                out.as_mut_ptr(),
                &mut reason,
            )
        };
        match status {
            0 => Ok(out),
            s if s == ERROR_POLICY_REFUSED as i32 => Err(reason),
            s => panic!("status {s}"),
        }
    }

    /// Three faces at a box corner: the radius-1 sphere sits at (1,1,1), touching each.
    #[test]
    fn box_corner_sphere() {
        let b = block([4.0, 4.0, 4.0]);
        let picks = [[0.0, 0.5, 0.7], [0.6, 0.0, 0.4], [0.3, 0.8, 0.0]];
        let got = sphere([&b, &b, &b], picks, 1.0).unwrap();
        for (k, c) in got[..3].iter().enumerate() {
            assert!((c - 1.0).abs() < 1e-9, "centre {k}: {got:?}");
        }
        let feet = [[0.0, 1.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 0.0]];
        for (k, f) in feet.iter().enumerate() {
            for j in 0..3 {
                assert!((got[3 + 3 * k + j] - f[j]).abs() < 1e-9, "{got:?}");
            }
        }
    }

    /// Three parallel faces (the top, the bottom and the top again) have no such sphere.
    #[test]
    fn parallel_faces_have_no_sphere() {
        let b = block([4.0, 4.0, 4.0]);
        let picks = [[1.0, 1.0, 4.0], [2.0, 2.0, 0.0], [3.0, 1.0, 4.0]];
        assert_eq!(sphere([&b, &b, &b], picks, 1.0), Err(REASON_NO_MEETING));
    }
}
