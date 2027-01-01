//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `PushPull` on one closed solid (`cpp/push_pull.inc`): each picked planar face
//! offset along its outward normal, the surrounding faces extended or trimmed on their own
//! surfaces, the solid kept closed. A surrounding surface that cannot be extended exactly
//! and a push that runs into another part of the solid are refused by reason
//! (`ERROR_POLICY_REFUSED` with `*reason` set), never approximated.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_push_pull(
        input: *const u8,
        length: usize,
        faces: *const u32,
        count: usize,
        distance: f64,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        reason: *mut i32,
    ) -> i32;
}

/// Refusal reasons written to `*reason` with `ERROR_POLICY_REFUSED`.
pub const REASON_NOT_SOLID: i32 = 1;
pub const REASON_NO_SUCH_FACE: i32 = 2;
pub const REASON_NOT_PLANAR: i32 = 3;
pub const REASON_SURROUNDING: i32 = 4;
pub const REASON_EDGE_VANISHES: i32 = 5;
pub const REASON_RUNS_INTO_SOLID: i32 = 6;
pub const REASON_INVALID_RESULT: i32 = 7;

/// The closed solid `input` (BinTools) with its planar faces `faces[..count]` (0-based
/// `TopExp::MapShapes(TopAbs_FACE)` order) offset by `distance` along their outward normals
/// (negative: inward), written as BinTools at `format` (1..=4). Two-pass buffer contract as
/// `delete_faces_v1`; `distance` must be finite and not zero.
/// # Safety
/// `input` readable for `length` bytes, `faces` for `count` u32; `output` writable for
/// `capacity` bytes; `reason` writable; the spans must not overlap.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_push_pull_v1(
    input: *const u8,
    length: usize,
    faces: *const u32,
    count: usize,
    distance: f64,
    format: u32,
    output: *mut u8,
    capacity: usize,
    reason: *mut i32,
) -> i64 {
    if length == 0
        || length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
        || count > crate::delete_faces::MAX_FACES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if count == 0
        || !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(faces, count)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || spans_overlap(faces.cast::<u8>(), count * 4, output, capacity)
        || !span_metadata_is_valid(reason.cast_const(), 1)
        || !(1..=4).contains(&format)
        || !distance.is_finite()
        || distance == 0.0
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_push_pull(
                input,
                length,
                faces,
                count,
                distance,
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
    use crate::document_master::{narwhal_geometry_core_shape_summary_v1, SUMMARY_VALUES};
    use std::f64::consts::PI;
    use std::ptr;

    // Summary slots (document_master): airtight, face types (GeomAbs order), bounds, volume,
    // faces, edges.
    const AIRTIGHT: usize = 2;
    const PLANE: usize = 3;
    const CYLINDER: usize = 4;
    const BOUNDS: usize = 15;
    const VOLUME: usize = 21;
    const FACES: usize = 22;

    fn two_pass(call: impl Fn(*mut u8, usize) -> i64) -> Result<Vec<u8>, i64> {
        let n = call(ptr::null_mut(), 0);
        if n <= 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        Ok(out)
    }

    fn fixture(kind: u32) -> Vec<u8> {
        two_pass(|o, c| unsafe {
            crate::face_edit::narwhal_geometry_core_face_edit_fixture_v1(kind, o, c)
        })
        .unwrap()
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
        .unwrap()
    }

    fn cube() -> Vec<u8> {
        replay(r#"{"kind":"box","dx":10,"dy":10,"dz":10}"#)
    }

    /// Square cross-sections of half-width 2 - z: base z = 0, top z = 1.
    fn frustum() -> Vec<u8> {
        replay(
            r#"{"kind":"polyhedron","vertices":[[-2,-2,0],[2,-2,0],[2,2,0],[-2,2,0],[-1,-1,1],[1,-1,1],[1,1,1],[-1,1,1]],"faces":[[[4,3,2,1]],[[5,6,7,8]],[[1,2,6,5]],[[2,3,7,6]],[[3,4,8,7]],[[4,1,5,8]]]}"#,
        )
    }

    fn push(b: &[u8], faces: &[u32], distance: f64) -> Result<Vec<u8>, i32> {
        let reason = std::cell::Cell::new(0i32);
        two_pass(|o, c| unsafe {
            narwhal_geometry_core_push_pull_v1(
                b.as_ptr(),
                b.len(),
                faces.as_ptr(),
                faces.len(),
                distance,
                3,
                o,
                c,
                reason.as_ptr(),
            )
        })
        .map_err(|n| {
            assert_eq!(n, ERROR_POLICY_REFUSED, "a refusal with a reason");
            reason.get()
        })
    }

    fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
        let mut out = [0.0; SUMMARY_VALUES];
        let status = unsafe {
            narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr())
        };
        assert_eq!(status, 0);
        out
    }

    /// The face whose own bounds are `lo`..`hi`.
    fn face(b: &[u8], lo: [f64; 3], hi: [f64; 3]) -> u32 {
        let n = summary(b)[FACES] as u32;
        (0..n)
            .find(|k| {
                let others: Vec<u32> = (0..n).filter(|j| j != k).collect();
                two_pass(|o, c| unsafe {
                    crate::delete_faces::narwhal_geometry_core_delete_faces_v1(
                        b.as_ptr(),
                        b.len(),
                        others.as_ptr(),
                        others.len(),
                        3,
                        o,
                        c,
                    )
                })
                .is_ok_and(|one| {
                    let s = summary(&one);
                    (0..3).all(|i| {
                        (s[BOUNDS + i] - lo[i]).abs() < 1e-6
                            && (s[BOUNDS + 3 + i] - hi[i]).abs() < 1e-6
                    })
                })
            })
            .expect("a face there")
    }

    /// One closed solid of `volume` with `planes` planar and `cylinders` cylindrical faces
    /// and no other face.
    fn check(b: &[u8], volume: f64, planes: u32, cylinders: u32) {
        let s = summary(b);
        assert_eq!(s[AIRTIGHT], 1.0);
        assert!(
            (s[VOLUME] - volume).abs() <= 1e-9 * volume,
            "volume {} for {volume}",
            s[VOLUME]
        );
        assert_eq!(
            (s[PLANE] as u32, s[CYLINDER] as u32, s[FACES] as u32),
            (planes, cylinders, planes + cylinders)
        );
    }

    fn edges(b: &[u8]) -> usize {
        let json = two_pass(|o, c| unsafe {
            crate::exact_conversion::narwhal_geometry_core_edge_curves_v1(b.as_ptr(), b.len(), o, c)
        })
        .unwrap();
        serde_json::from_slice::<Vec<serde_json::Value>>(&json)
            .unwrap()
            .len()
    }

    /// Outward is away from the solid on all six sides, whichever way a face is stored.
    #[test]
    fn every_side_of_a_box_moves_outward() {
        let b = cube();
        for axis in 0..3 {
            for at in [0.0, 10.0] {
                let (mut lo, mut hi) = ([0.0; 3], [10.0; 3]);
                (lo[axis], hi[axis]) = (at, at);
                let side = face(&b, lo, hi);
                check(&push(&b, &[side], 2.0).unwrap(), 1200.0, 6, 0);
                check(&push(&b, &[side], -2.0).unwrap(), 800.0, 6, 0);
            }
        }
    }

    /// 2 x 3 x 4 with a bottom edge in two pieces: a push elsewhere leaves both.
    #[test]
    fn an_edge_split_elsewhere_stays_split() {
        let b = two_pass(|o, c| unsafe {
            crate::merge_edges::narwhal_geometry_core_merge_edges_fixture_v1(0, o, c)
        })
        .unwrap();
        assert_eq!(edges(&b), 13);
        let top = face(&b, [0., 0., 4.], [2., 3., 4.]);
        let r = push(&b, &[top], 1.0).unwrap();
        check(&r, 30.0, 6, 0);
        assert_eq!(edges(&r), 13);
    }

    #[test]
    fn a_box_top_pushed_out_and_in_stays_a_six_face_box() {
        let b = cube();
        let top = face(&b, [0., 0., 10.], [10., 10., 10.]);
        for (d, volume) in [(2.0, 1200.0), (-3.0, 700.0)] {
            let r = push(&b, &[top], d).unwrap();
            check(&r, volume, 6, 0);
            assert!((summary(&r)[BOUNDS + 5] - (10.0 + d)).abs() < 1e-6);
            assert_eq!(edges(&r), 12, "no wall or edge is left split");
        }
        // All the way through, and past the far side.
        for d in [-10.0, -12.0] {
            assert_eq!(push(&b, &[top], d), Err(REASON_RUNS_INTO_SOLID));
        }
    }

    /// The slanted walls keep their planes: V(a..b) = 4/3 ((2 - a)^3 - (2 - b)^3).
    #[test]
    fn slanted_walls_extend_on_their_own_planes() {
        let b = frustum();
        let cube = |x: f64| x * x * x;
        let v = |a: f64, b: f64| 4.0 / 3.0 * (cube(2.0 - a) - cube(2.0 - b));
        check(&b, v(0.0, 1.0), 6, 0);
        let top = face(&b, [-1., -1., 1.], [1., 1., 1.]);
        let base = face(&b, [-2., -2., 0.], [2., 2., 0.]);
        check(&push(&b, &[top], 0.5).unwrap(), v(0.0, 1.5), 6, 0);
        check(&push(&b, &[top], -0.5).unwrap(), v(0.0, 0.5), 6, 0);
        check(&push(&b, &[base], 1.0).unwrap(), v(-1.0, 1.0), 6, 0);
        // Past the apex at z = 2 the top edges would vanish and turn round.
        for d in [1.0, 1.5] {
            assert_eq!(push(&b, &[top], d), Err(REASON_EDGE_VANISHES));
        }
        // A slanted wall itself: still closed, and its neighbours on their planes.
        let wall = face(&b, [-2., -2., 0.], [2., -1., 1.]);
        let s = summary(&push(&b, &[wall], 0.25).unwrap());
        assert_eq!((s[AIRTIGHT], s[PLANE], s[FACES]), (1.0, 6.0, 6.0));
        assert!((s[BOUNDS + 1] - (-2.0 - 0.25 * 2f64.sqrt())).abs() < 1e-6);
    }

    #[test]
    fn a_hole_follows_the_face_and_a_blind_hole_bottom_moves() {
        let b = fixture(2);
        let top = face(&b, [0., 0., 4.], [4., 4., 4.]);
        check(&push(&b, &[top], 2.0).unwrap(), 6.0 * (16.0 - PI), 6, 1);
        check(&push(&b, &[top], -1.0).unwrap(), 3.0 * (16.0 - PI), 6, 1);
        // The bottom of a blind hole (z = 2): shallower, deeper, through.
        let b = fixture(3);
        let bottom = face(&b, [1., 1., 2.], [3., 3., 2.]);
        check(&push(&b, &[bottom], 1.0).unwrap(), 64.0 - PI, 7, 1);
        check(&push(&b, &[bottom], -1.0).unwrap(), 64.0 - 3.0 * PI, 7, 1);
        check(&push(&b, &[bottom], -2.0).unwrap(), 64.0 - 4.0 * PI, 6, 1);
        assert_eq!(push(&b, &[bottom], -3.0), Err(REASON_RUNS_INTO_SOLID));
    }

    #[test]
    fn one_half_of_a_split_face_leaves_a_straight_step() {
        let b = fixture(17); // 2 x 3 x 4, the top split at x = 1
        let left = face(&b, [0., 0., 4.], [1., 3., 4.]);
        let right = face(&b, [1., 0., 4.], [2., 3., 4.]);
        check(&push(&b, &[left], 2.0).unwrap(), 30.0, 8, 0);
        check(&push(&b, &[left], -1.0).unwrap(), 21.0, 8, 0);
        // Both halves: the step closes again and the split stays.
        check(&push(&b, &[left, right], 2.0).unwrap(), 36.0, 7, 0);
        check(&push(&b, &[right, left], -1.0).unwrap(), 18.0, 7, 0);
        // The far wall: the split it borders goes on over the new part.
        let far = face(&b, [0., 3., 0.], [2., 3., 4.]);
        check(&push(&b, &[far], 1.0).unwrap(), 32.0, 7, 0);
    }

    #[test]
    fn adjacent_faces_move_together_in_either_order() {
        let b = cube();
        let x = face(&b, [10., 0., 0.], [10., 10., 10.]);
        let y = face(&b, [0., 10., 0.], [10., 10., 10.]);
        check(&push(&b, &[x, y], 2.0).unwrap(), 1440.0, 6, 0);
        check(&push(&b, &[y, x], 2.0).unwrap(), 1440.0, 6, 0);
        check(&push(&b, &[x, y], -2.0).unwrap(), 640.0, 6, 0);
    }

    #[test]
    fn walls_along_the_push_may_be_curved() {
        let b = fixture(10); // r = 1, z 0..3
        let cap = face(&b, [-1., -1., 3.], [1., 1., 3.]);
        check(&push(&b, &[cap], 1.0).unwrap(), 4.0 * PI, 2, 1);
        check(&push(&b, &[cap], -1.0).unwrap(), 2.0 * PI, 2, 1);
    }

    #[test]
    fn a_push_into_another_part_of_the_solid_is_refused() {
        let b = fixture(13); // 3 x 1 x 1 with a slot x 1..2, z 0.5..1
        let wall = face(&b, [1., 0., 0.5], [1., 1., 1.]);
        let s = summary(&push(&b, &[wall], 0.5).unwrap());
        assert!((s[VOLUME] - 2.75).abs() < 1e-9 && s[AIRTIGHT] == 1.0);
        // Exactly up to the other side the slot is filled: the bar is a box again.
        let s = summary(&push(&b, &[wall], 1.0).unwrap());
        assert!((s[VOLUME] - 3.0).abs() < 1e-9 && s[AIRTIGHT] == 1.0);
        assert_eq!(s[FACES], 6.0);
        assert_eq!(push(&b, &[wall], 1.5), Err(REASON_RUNS_INTO_SOLID));
    }

    #[test]
    fn what_cannot_be_exact_is_refused_by_reason() {
        let open = fixture(1);
        assert_eq!(push(&open, &[0], 1.0), Err(REASON_NOT_SOLID));
        let b = cube();
        assert_eq!(push(&b, &[6], 1.0), Err(REASON_NO_SUCH_FACE));
        assert_eq!(push(&b, &[0, 0], 1.0), Err(REASON_NO_SUCH_FACE));
        let cylinder = fixture(10);
        let side = face(&cylinder, [-1., -1., 0.], [1., 1., 3.]);
        assert_eq!(push(&cylinder, &[side], 1.0), Err(REASON_NOT_PLANAR));
        let cone = fixture(11);
        let base = face(&cone, [-2., -2., 0.], [2., 2., 0.]);
        assert_eq!(push(&cone, &[base], 1.0), Err(REASON_SURROUNDING));
        let mut reason = 0;
        for d in [0.0, f64::NAN, f64::INFINITY] {
            let n = unsafe {
                narwhal_geometry_core_push_pull_v1(
                    b.as_ptr(),
                    b.len(),
                    [0u32].as_ptr(),
                    1,
                    d,
                    3,
                    ptr::null_mut(),
                    0,
                    &mut reason,
                )
            };
            assert_eq!(n, ERROR_INVALID_ARGUMENT, "{d}");
        }
    }
}
