// SPDX-License-Identifier: GPL-3.0-or-later
//! Occlusion-ray preparation for shaded picking (display data only).
//!
//! The caller casts this ray against Blender's binary32 BVH of the DRAWN faces and
//! culls a candidate when its depth lies behind the first hit. MEASURED (FilletEdge
//! one-click, orthographic pane): the ray starts on the near clip plane, which sits
//! `clip_end / 2` from the scene. With `clip_end = 1e5` the binary32 hit carries an
//! error of ~3e-3 units, far beyond the depth comparison's 1e-5 relative tolerance,
//! so a box edge lying ON its own top face was culled as hidden. The pane's clip
//! range is applied by a deferred timer, which is why the failure followed load.
//!
//! OURS: two principled corrections, both display-only.
//! 1. Start the ray where it enters the occluders' bounds. Nothing in the tree lies
//!    before that point, so the first hit is unchanged, but binary32 now works at
//!    the scene's own coordinate magnitude instead of the clip distance.
//! 2. Report the binary32 slack of that magnitude, so equal depths compare equal.

/// Binary32 rounding steps allowed in a BVH hit (coordinates, `t`, and products).
pub(crate) const OCCLUSION_F32_ULPS: f64 = 16.0;

/// A clipped occlusion ray: `origin`, remaining `limit`, and depth `slack`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OcclusionRay {
    pub origin: [f64; 3],
    pub limit: f64,
    pub slack: f64,
}

/// Binary32 working slack for coordinates of magnitude up to `magnitude`.
pub(crate) fn f32_slack(magnitude: f64) -> f64 {
    OCCLUSION_F32_ULPS * f64::from(f32::EPSILON) * magnitude.max(1.0)
}

/// Clip `origin + t * direction`, `0 <= t <= limit`, to the occluder bounds.
///
/// `None` means the ray never meets the bounds, so nothing can occlude along it.
/// The bounds are padded by the binary32 slack so faces lying on them are kept.
pub(crate) fn occlusion_ray(
    origin: [f64; 3],
    direction: [f64; 3],
    limit: f64,
    lower: [f64; 3],
    upper: [f64; 3],
) -> Option<OcclusionRay> {
    let magnitude = lower
        .iter()
        .chain(upper.iter())
        .fold(0.0_f64, |acc, value| acc.max(value.abs()));
    let slack = f32_slack(magnitude);
    let (mut near, mut far) = (0.0_f64, limit);
    for axis in 0..3 {
        let low = lower[axis] - slack;
        let high = upper[axis] + slack;
        if direction[axis] == 0.0 {
            if origin[axis] < low || origin[axis] > high {
                return None;
            }
            continue;
        }
        let a = (low - origin[axis]) / direction[axis];
        let b = (high - origin[axis]) / direction[axis];
        near = near.max(a.min(b));
        far = far.min(a.max(b));
        if near > far {
            return None;
        }
    }
    Some(OcclusionRay {
        origin: [
            origin[0] + direction[0] * near,
            origin[1] + direction[1] * near,
            origin[2] + direction[2] * near,
        ],
        limit: far - near,
        slack,
    })
}

/// The shaded-pick rule: is a candidate at `depth` hidden behind `front_depth`?
#[cfg(test)]
pub(crate) fn hidden(depth: f64, front_depth: f64, slack: f64) -> bool {
    depth > front_depth + (1e-5 * front_depth.abs().max(1.0)).max(slack)
}

fn finite3(values: &[f64]) -> Option<[f64; 3]> {
    if values.iter().all(|value| value.is_finite()) {
        Some([values[0], values[1], values[2]])
    } else {
        None
    }
}

/// C ABI for [`occlusion_ray`]. Writes `out[0..5] = origin xyz, limit, slack`.
///
/// Returns 1 when the caller must cast the clipped ray, 0 when nothing can occlude
/// (only `out[4]`, the slack, is written), and a negative error for invalid input.
///
/// # Safety
///
/// `origin`, `direction`, `lower` and `upper` must each point to 3 readable f64
/// values and `out` to 5 writable f64 values, correctly aligned and non-overlapping.
#[no_mangle]
pub unsafe extern "C" fn narwhal_occlusion_ray_f64(
    origin_ptr: *const f64,
    direction_ptr: *const f64,
    limit: f64,
    lower_ptr: *const f64,
    upper_ptr: *const f64,
    out_ptr: *mut f64,
) -> i32 {
    if origin_ptr.is_null()
        || direction_ptr.is_null()
        || lower_ptr.is_null()
        || upper_ptr.is_null()
        || out_ptr.is_null()
    {
        return crate::ERR_NULL;
    }
    let read = |pointer: *const f64| finite3(std::slice::from_raw_parts(pointer, 3));
    let (Some(origin), Some(direction), Some(lower), Some(upper)) = (
        read(origin_ptr),
        read(direction_ptr),
        read(lower_ptr),
        read(upper_ptr),
    ) else {
        return crate::ERR_INPUT;
    };
    let length = direction
        .iter()
        .map(|value| value * value)
        .sum::<f64>()
        .sqrt();
    if !limit.is_finite()
        || limit < 0.0
        || length.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        || (0..3).any(|axis| lower[axis] > upper[axis])
    {
        return crate::ERR_INPUT;
    }
    let out = std::slice::from_raw_parts_mut(out_ptr, 5);
    match occlusion_ray(origin, direction, limit, lower, upper) {
        Some(ray) => {
            out[..3].copy_from_slice(&ray.origin);
            out[3] = ray.limit;
            out[4] = ray.slack;
            1
        }
        None => {
            let magnitude = lower
                .iter()
                .chain(upper.iter())
                .fold(0.0_f64, |acc, value| acc.max(value.abs()));
            out[4] = f32_slack(magnitude);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The front depth a binary32 BVH may report for the point at `depth`: the exact
    /// depth pushed NEAR by four binary32 ulps of the ray's working magnitude (the
    /// larger of its origin and the hit). MEASURED with Blender's BVH on this scene:
    /// at clip_end 1e5 the on-face error reached 19x the old 1e-5 relative tolerance,
    /// about three ulps of the 5e4 origin; four is the worst case modelled here.
    fn f32_front_depth(depth: f64, origin: [f64; 3], hit: [f64; 3]) -> f64 {
        let magnitude = origin
            .iter()
            .chain(hit.iter())
            .fold(0.0_f64, |a, v| a.max(v.abs()));
        let ulp = f64::from(f32::EPSILON) * 2.0_f64.powi(magnitude.log2().floor() as i32);
        depth - 4.0 * ulp
    }

    fn unit(v: [f64; 3]) -> [f64; 3] {
        let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        v.map(|c| c / n)
    }

    /// The FilletEdge scene: a 300..320 x 300..320 x 0..10 box under a tilted
    /// orthographic Top view, its near plane `clip_end / 2` away.
    fn scene(clip_end: f64, point: [f64; 3]) -> ([f64; 3], [f64; 3], f64, [f64; 3]) {
        let direction = unit([0.25, -0.35, -1.0]);
        let back = clip_end / 2.0;
        let origin = [
            point[0] - direction[0] * back,
            point[1] - direction[1] * back,
            point[2] - direction[2] * back,
        ];
        // View depth is measured from the camera, 60 units from the view centre.
        let eye = [
            310.0 - direction[0] * 60.0,
            310.0 - direction[1] * 60.0,
            -direction[2] * 60.0,
        ];
        (origin, direction, clip_end, eye)
    }

    const LOWER: [f64; 3] = [300.0, 300.0, 0.0];
    const UPPER: [f64; 3] = [320.0, 320.0, 10.0];

    fn depth(point: [f64; 3], eye: [f64; 3], direction: [f64; 3]) -> f64 {
        (0..3).map(|i| (point[i] - eye[i]) * direction[i]).sum()
    }

    #[test]
    fn unclipped_far_origin_culls_an_edge_on_its_own_face() {
        // The defect: rays from a far near plane, no clipping, no slack.
        for clip_end in [1e5, 1e6, 1e7] {
            let point = [310.0, 300.0, 10.0];
            let (origin, direction, _limit, eye) = scene(clip_end, point);
            let exact = depth(point, eye, direction);
            let front = f32_front_depth(exact, origin, point);
            assert!(
                hidden(exact, front, 0.0),
                "the model must expose the defect at {clip_end}"
            );
        }
    }

    #[test]
    fn edge_on_its_own_face_is_visible_at_any_clip_range() {
        for clip_end in [1e3, 1e4, 1e5, 1e6, 1e7] {
            for k in 0..=200 {
                let point = [300.0 + 0.1 * f64::from(k), 300.0, 10.0];
                let (origin, direction, limit, eye) = scene(clip_end, point);
                let ray = occlusion_ray(origin, direction, limit, LOWER, UPPER)
                    .expect("the ray reaches the box");
                let exact = depth(point, eye, direction);
                let front = f32_front_depth(exact, ray.origin, point);
                assert!(
                    !hidden(exact, front, ray.slack),
                    "edge point {point:?} culled at clip_end {clip_end}"
                );
            }
        }
    }

    #[test]
    fn genuinely_hidden_edge_stays_hidden() {
        // A bottom-face point (z = 0) behind the top face (z = 10), and one only 0.01
        // below the top face: even with the hit pushed FAR by the same binary32 error,
        // both remain hidden at every clip range.
        for clip_end in [1e3, 1e5, 1e7] {
            for (point, gap) in [([310.0, 310.0, 0.0], 10.0), ([310.0, 310.0, 9.99], 0.01)] {
                let (origin, direction, limit, eye) = scene(clip_end, point);
                let ray = occlusion_ray(origin, direction, limit, LOWER, UPPER)
                    .expect("the ray reaches the box");
                let exact = depth(point, eye, direction);
                let surface = exact - gap / -direction[2];
                let front = 2.0 * surface - f32_front_depth(surface, ray.origin, point);
                assert!(
                    hidden(exact, front, ray.slack),
                    "hidden point {point:?} shown at clip_end {clip_end}"
                );
            }
        }
    }

    #[test]
    fn close_view_far_from_the_world_origin_keeps_the_edge() {
        // Coordinates near 1e5 seen from 1 unit away: the 1e-5 relative depth tolerance
        // is smaller than one binary32 ulp there, so only the slack keeps the edge.
        let (lower, upper) = ([1.0e5, 1.0e5, 0.0], [1.0e5 + 1.0, 1.0e5 + 1.0, 1.0]);
        let direction = unit([0.25, -0.35, -1.0]);
        let point = [1.0e5 + 0.5, 1.0e5, 1.0];
        let eye = [
            point[0] - direction[0],
            point[1] - direction[1],
            point[2] - direction[2],
        ];
        let origin = [
            eye[0] + direction[0] * 0.01,
            eye[1] + direction[1] * 0.01,
            eye[2] + direction[2] * 0.01,
        ];
        let ray = occlusion_ray(origin, direction, 1e3, lower, upper).expect("reaches the box");
        let exact = depth(point, eye, direction);
        let front = f32_front_depth(exact, ray.origin, point);
        assert!(
            hidden(exact, front, 0.0),
            "the relative tolerance alone must lose here"
        );
        assert!(
            !hidden(exact, front, ray.slack),
            "the binary32 slack keeps the edge"
        );
    }

    #[test]
    fn clipping_keeps_the_first_hit_and_misses_report_none() {
        let (origin, direction, limit, _eye) = scene(1e5, [310.0, 310.0, 10.0]);
        let ray = occlusion_ray(origin, direction, limit, LOWER, UPPER).unwrap();
        // The clipped origin sits on the padded bounds, before the top face.
        assert!(ray.origin[2] >= 10.0 && ray.origin[2] <= 10.0 + 2.0 * ray.slack + 1e-9);
        assert!(ray.limit > 0.0 && ray.limit < limit);
        let far_off = [origin[0] + 1000.0, origin[1], origin[2]];
        assert_eq!(occlusion_ray(far_off, direction, limit, LOWER, UPPER), None);
        // A ray that stops before the bounds cannot be occluded either.
        assert_eq!(occlusion_ray(origin, direction, 10.0, LOWER, UPPER), None);
    }

    #[test]
    fn abi_rejects_invalid_input_and_reports_rays() {
        let (origin, direction, limit, _eye) = scene(1e5, [310.0, 310.0, 10.0]);
        let mut out = [f64::NAN; 5];
        unsafe {
            let call = |o: &[f64; 3],
                        d: &[f64; 3],
                        l: f64,
                        lo: &[f64; 3],
                        hi: &[f64; 3],
                        out: &mut [f64; 5]| {
                narwhal_occlusion_ray_f64(
                    o.as_ptr(),
                    d.as_ptr(),
                    l,
                    lo.as_ptr(),
                    hi.as_ptr(),
                    out.as_mut_ptr(),
                )
            };
            assert_eq!(
                call(&origin, &direction, limit, &LOWER, &UPPER, &mut out),
                1
            );
            assert_eq!(
                out[3],
                occlusion_ray(origin, direction, limit, LOWER, UPPER)
                    .unwrap()
                    .limit
            );
            assert_eq!(
                call(&origin, &[0.0; 3], limit, &LOWER, &UPPER, &mut out),
                crate::ERR_INPUT
            );
            assert_eq!(
                call(&origin, &direction, f64::NAN, &LOWER, &UPPER, &mut out),
                crate::ERR_INPUT
            );
            assert_eq!(
                call(&origin, &direction, limit, &UPPER, &LOWER, &mut out),
                crate::ERR_INPUT
            );
            assert_eq!(
                narwhal_occlusion_ray_f64(
                    std::ptr::null(),
                    direction.as_ptr(),
                    limit,
                    LOWER.as_ptr(),
                    UPPER.as_ptr(),
                    out.as_mut_ptr()
                ),
                crate::ERR_NULL
            );
        }
    }
}
