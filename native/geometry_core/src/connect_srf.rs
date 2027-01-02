//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `ConnectSrf` on two exact single-face masters (`cpp/connect_srf.inc`, and
//! `cpp/connect_srf_curved.inc` where a surface is curved): each face extended past its picked
//! edge to the exact curve where the two surfaces meet and trimmed there. What has no such
//! curve, or is not implemented yet, is refused by reason (`ERROR_POLICY_REFUSED` with
//! `*reason` set), never approximated.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_connect_srf(
        a: *const u8,
        a_length: usize,
        edge_a: u32,
        b: *const u8,
        b_length: usize,
        edge_b: u32,
        line: u32,
        which: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        reason: *mut i32,
    ) -> i32;
}

/// Refusal reasons written to `*reason` with `ERROR_POLICY_REFUSED`.
pub const REASON_NOT_IMPLEMENTED_KIND: i32 = 1;
pub const REASON_CANNOT_MEET: i32 = 2;
pub const REASON_EDGE_NOT_STRAIGHT: i32 = 3;
pub const REASON_CROSSES_EDGE: i32 = 4;
pub const REASON_NOT_ONE_FACE: i32 = 5;
pub const REASON_NO_SUCH_EDGE: i32 = 6;
pub const REASON_NO_EXACT_CURVE: i32 = 7;
pub const REASON_CLOSED_OR_POINT: i32 = 8;
pub const REASON_TRIMMED: i32 = 9;
pub const REASON_OUT_OF_REACH: i32 = 10;
pub const REASON_NO_STRAIGHT_EXTENSION: i32 = 11;
pub const REASON_MEET_ALREADY: i32 = 12;

/// Face `a` (BinTools, one face) extended past its edge `edge_a` and face `b` past `edge_b`
/// (0-based `TopExp::MapShapes(TopAbs_EDGE)` order) to the curve where they meet, trimmed
/// there; `line` 1 carries a curved surface straight on, 0 smoothly; `which` 0 writes `a`'s result, 1 `b`'s, as BinTools at `format` (1..=4). Two-pass
/// buffer contract as `delete_faces_v1`.
/// # Safety
/// `a`/`b` readable for their lengths; `output` writable for `capacity` bytes; `reason`
/// writable; the spans must not overlap.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_connect_srf_v2(
    a: *const u8,
    a_length: usize,
    edge_a: u32,
    b: *const u8,
    b_length: usize,
    edge_b: u32,
    line: u32,
    which: u32,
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
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(a, a_length, output, capacity)
        || spans_overlap(b, b_length, output, capacity)
        || reason.is_null()
        || line > 1
        || which > 1
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_connect_srf(
                a,
                a_length,
                edge_a,
                b,
                b_length,
                edge_b,
                line,
                which,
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

extern "C" {
    #[cfg(any(test, feature = "test-fixtures"))]
    fn narwhal_occt_adapter_connect_srf_fixture(
        kind: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): a ConnectSrf input face, BinTools v3 (see `connect_srf.inc`).
/// Returns the byte count (with `capacity == 0`: the size needed) or a negative error.
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_connect_srf_fixture_v1(
    kind: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 27 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status =
        unsafe { narwhal_occt_adapter_connect_srf_fixture(kind, output, capacity, &mut required) };
    if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
        required as i64
    } else {
        adapter_error(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_master::{narwhal_geometry_core_shape_summary_v1, SUMMARY_VALUES};
    use narwhal_detmath::DetMath;
    use std::ptr;

    extern "C" {
        fn narwhal_occt_adapter_edge_count(input: *const u8, length: usize) -> i32;
        fn narwhal_occt_adapter_connect_srf_report(
            input: *const u8,
            length: usize,
            out: *mut f64,
        ) -> i32;
    }

    fn fixture(kind: u32) -> Vec<u8> {
        let n = unsafe { narwhal_geometry_core_connect_srf_fixture_v1(kind, ptr::null_mut(), 0) };
        assert!(n > 0);
        let mut b = vec![0u8; n as usize];
        assert_eq!(
            unsafe { narwhal_geometry_core_connect_srf_fixture_v1(kind, b.as_mut_ptr(), b.len()) },
            n
        );
        b
    }

    fn connect(a: &[u8], ea: u32, b: &[u8], eb: u32, which: u32) -> Result<Vec<u8>, (i64, i32)> {
        connect_style(a, ea, b, eb, 0, which)
    }

    fn connect_style(
        a: &[u8],
        ea: u32,
        b: &[u8],
        eb: u32,
        line: u32,
        which: u32,
    ) -> Result<Vec<u8>, (i64, i32)> {
        let mut reason = 0;
        let call = |out: *mut u8, cap: usize, reason: &mut i32| unsafe {
            narwhal_geometry_core_connect_srf_v2(
                a.as_ptr(),
                a.len(),
                ea,
                b.as_ptr(),
                b.len(),
                eb,
                line,
                which,
                3,
                out,
                cap,
                reason,
            )
        };
        let n = call(ptr::null_mut(), 0, &mut reason);
        if n < 0 {
            return Err((n, reason));
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len(), &mut reason), n);
        Ok(out)
    }

    fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
        let mut out = [0.0; SUMMARY_VALUES];
        assert_eq!(
            unsafe {
                narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr())
            },
            0
        );
        out
    }

    /// Bounds (xmin, ymin, zmin, xmax, ymax, zmax): summary values 15..21.
    fn bounds(b: &[u8]) -> [f64; 6] {
        let s = summary(b);
        [s[15], s[16], s[17], s[18], s[19], s[20]]
    }

    /// The number of distinct edges of a BinTools shape.
    fn edge_count(b: &[u8]) -> u32 {
        unsafe { narwhal_occt_adapter_edge_count(b.as_ptr(), b.len()) as u32 }
    }

    fn close(a: [f64; 6], b: [f64; 6]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-9)
    }

    /// Two perpendicular squares one unit apart: connecting A's x = 2 edge and B's z = 1
    /// edge extends A to x = 3 and B down to z = 0, meeting on the line x = 3, z = 0. Both
    /// stay one PLANE face.
    #[test]
    fn perpendicular_planes_meet_at_their_intersection_line() {
        let (a, b) = (fixture(0), fixture(1));
        let want_a = [0.0, 0.0, 0.0, 3.0, 2.0, 0.0];
        let want_b = [3.0, 0.0, 0.0, 3.0, 2.0, 3.0];
        let mut found = None;
        for ea in 0..edge_count(&a) {
            for eb in 0..edge_count(&b) {
                let (Ok(ra), Ok(rb)) = (connect(&a, ea, &b, eb, 0), connect(&a, ea, &b, eb, 1))
                else {
                    continue;
                };
                if close(bounds(&ra), want_a) && close(bounds(&rb), want_b) {
                    found = Some((ra, rb));
                }
            }
        }
        let (ra, rb) = found.expect("one edge pair meets on x = 3, z = 0");
        for r in [&ra, &rb] {
            let s = summary(r);
            assert_eq!(
                (s[1], s[3], s[22]),
                (1.0, 1.0, 1.0),
                "valid, one PLANE face"
            );
        }
    }

    /// A square crossing the other's plane is cut back to the line (z = 0), not extended.
    #[test]
    fn a_face_across_the_line_is_trimmed_to_it() {
        let (a, b) = (fixture(0), fixture(4));
        let mut trimmed = Vec::new();
        for ea in 0..edge_count(&a) {
            for eb in 0..edge_count(&b) {
                if let Ok(rb) = connect(&a, ea, &b, eb, 1) {
                    trimmed.push(bounds(&rb));
                }
            }
        }
        assert!(
            trimmed
                .iter()
                .any(|t| close(*t, [1.5, 0.0, 0.0, 1.5, 2.0, 1.0])),
            "{trimmed:?}"
        );
    }

    #[test]
    fn parallel_curved_and_bad_edges_are_refused_by_reason() {
        let (a, par, tube, b) = (fixture(0), fixture(2), fixture(3), fixture(1));
        assert_eq!(
            connect(&a, 0, &par, 0, 0),
            Err((ERROR_POLICY_REFUSED, REASON_CANNOT_MEET))
        );
        assert_eq!(
            connect(&a, 0, &tube, 0, 0),
            Err((ERROR_POLICY_REFUSED, REASON_CLOSED_OR_POINT))
        );
        assert_eq!(
            connect(&a, 99, &b, 0, 0),
            Err((ERROR_POLICY_REFUSED, REASON_NO_SUCH_EDGE))
        );
        assert!(connect(&[1, 2, 3], 0, &b, 0, 0).is_err());
    }

    struct Report {
        area: f64,
        tolerance: f64,
        /// Lines, circles and ellipses, other curves.
        edges: [f64; 3],
        normal: [f64; 3],
        middle: [f64; 3],
        /// The length of its edges.
        around: f64,
    }

    fn report(b: &[u8]) -> Report {
        let mut v = [0.0; 12];
        let status =
            unsafe { narwhal_occt_adapter_connect_srf_report(b.as_ptr(), b.len(), v.as_mut_ptr()) };
        assert_eq!(status, 0);
        Report {
            area: v[0],
            tolerance: v[1],
            edges: [v[2], v[3], v[4]],
            normal: [v[5], v[6], v[7]],
            middle: [v[8], v[9], v[10]],
            around: v[11],
        }
    }

    const NEAR: f64 = 1e-8;

    /// The results of every pair of edges of two fixtures whose areas are `want`.
    fn meetings(a: u32, b: u32, line: u32, want: [f64; 2]) -> Vec<[Vec<u8>; 2]> {
        let (a, b) = (fixture(a), fixture(b));
        let mut out = Vec::new();
        let mut seen = Vec::new();
        for ea in 0..edge_count(&a) {
            for eb in 0..edge_count(&b) {
                let pair = [0, 1].map(|which| connect_style(&a, ea, &b, eb, line, which));
                let [Ok(ra), Ok(rb)] = pair else {
                    seen.push(format!("{ea} {eb}: {:?}", pair.map(|p| p.map(|_| "made"))));
                    continue;
                };
                let (x, y) = (report(&ra), report(&rb));
                seen.push(format!("{ea} {eb}: areas {} {}", x.area, y.area));
                for r in [&ra, &rb] {
                    let s = summary(r);
                    assert_eq!((s[1], s[22]), (1.0, 1.0), "valid, one face");
                }
                assert!(x.tolerance <= 1e-6 && y.tolerance <= 1e-6);
                if (x.area - want[0]).abs() < NEAR && (y.area - want[1]).abs() < NEAR {
                    out.push([ra, rb]);
                }
            }
        }
        assert!(!out.is_empty(), "want {want:?}, have {seen:#?}");
        out
    }

    /// The area under the circle of radius `r` over 0.5..1.5.
    fn under_circle(r: f64) -> f64 {
        let f = |y: f64| 0.5 * (y * (r * r - y * y).sqrt() + r * r * (y / r).dasin());
        f(1.5) - f(0.5)
    }

    use std::f64::consts::PI;

    /// A quarter wall of radius 2 whose lower side is one unit above the floor: it comes down
    /// as the same cylinder, and the floor goes on to the wall's exact circle.
    #[test]
    fn a_cylinder_wall_and_a_floor_meet_in_a_circle() {
        for [wall, floor] in meetings(5, 6, 0, [3.0 * PI, under_circle(2.0) + 1.0]) {
            let s = summary(&wall);
            assert_eq!(s[3 + 1], 1.0, "still a cylinder");
            assert!((s[17]).abs() < 1e-9, "down to the floor: {}", s[17]);
            assert_eq!(report(&wall).edges, [2.0, 2.0, 0.0]);
            assert_eq!(summary(&floor)[3], 1.0, "still a plane");
            assert_eq!(report(&floor).edges, [3.0, 1.0, 0.0], "one exact circle");
            let r = report(&wall);
            assert!(
                r.normal[0] * r.middle[0] + r.normal[1] * r.middle[1] > 1.9,
                "its front stays outside"
            );
        }
    }

    /// A sloped plane cuts the same wall in an ellipse: the heights below it add up to 1.
    #[test]
    fn a_sloped_plane_cuts_the_wall_in_an_ellipse() {
        let a = fixture(5);
        let b = fixture(12);
        let mut made = 0;
        let mut seen = Vec::new();
        for ea in 0..4 {
            for eb in 0..4 {
                let wall = match connect(&a, ea, &b, eb, 0) {
                    Ok(wall) => wall,
                    Err(e) => {
                        seen.push(format!("{ea} {eb} {e:?}"));
                        continue;
                    }
                };
                let r = report(&wall);
                seen.push(format!("{ea} {eb} {}", r.area));
                if (r.area - (3.0 * PI - 1.0)).abs() < 1e-6 {
                    assert_eq!(r.edges, [2.0, 2.0, 0.0]);
                    let Ok(floor) = connect(&a, ea, &b, eb, 1) else {
                        continue;
                    };
                    assert_eq!(report(&floor).edges, [3.0, 1.0, 0.0]);
                    made += 1;
                }
            }
        }
        assert!(made > 0, "{seen:?}");
    }

    /// A wall over a freeform profile keeps the profile's own control points on the floor.
    #[test]
    fn a_freeform_wall_and_a_floor_meet_in_the_profile() {
        let length = report(&fixture(7)).area / 2.0;
        for [wall, floor] in meetings(7, 8, 0, [3.0 * length, 6.0]) {
            assert_eq!(report(&wall).edges, [2.0, 0.0, 2.0]);
            assert_eq!(report(&floor).edges, [3.0, 0.0, 1.0]);
            assert!(report(&wall).tolerance <= 1.1e-7);
        }
    }

    /// Past the end of its arc: Smooth goes on round the circle to x = -1, Line goes straight.
    #[test]
    fn a_wall_goes_on_round_or_straight() {
        let root = 3f64.sqrt();
        for [wall, _] in meetings(5, 9, 0, [8.0 * PI / 3.0, 2.0 * (5.0 - root)]) {
            assert_eq!(summary(&wall)[3 + 1], 1.0, "still a cylinder");
            assert_eq!(report(&wall).edges, [2.0, 2.0, 0.0]);
        }
        // From the other end it goes round through 0 degrees, to y = -sqrt(3).
        meetings(5, 9, 0, [14.0 * PI / 3.0, 2.0 * (5.0 + root)]);
        let (a, b) = (fixture(5), fixture(9));
        let mut made = 0;
        for (ea, eb) in (0..16).map(|k| (k / 4, k % 4)) {
            let pair = [0, 1].map(|which| connect_style(&a, ea, &b, eb, 1, which));
            let [Ok(wall), Ok(plane)] = pair else {
                continue;
            };
            made += 1;
            let r = report(&wall);
            assert!(
                (r.around - 2.0 * (PI + 1.0) - 4.0).abs() < NEAR,
                "{}",
                r.around
            );
            assert_eq!(r.edges, [2.0, 0.0, 2.0]);
            let s = summary(&wall);
            assert!((s[15] + 1.0).abs() < 1e-7 && (s[19] - 2.0).abs() < 1e-7);
            assert!((report(&plane).area - 6.0).abs() < NEAR);
            assert!(r.normal[0] * r.middle[0] + r.normal[1] * r.middle[1] > 1.0);
            assert_eq!(report(&plane).edges, [4.0, 0.0, 0.0]);
        }
        assert_eq!(made, 1);
    }

    #[test]
    fn a_sphere_a_cone_and_a_torus_are_carried_on_as_themselves() {
        let half = 0.5f64.sqrt();
        for [ball, top] in meetings(
            10,
            11,
            0,
            [2.0 * PI * (0.5 + half), under_circle(3f64.sqrt()) + 1.0],
        ) {
            assert_eq!(summary(&ball)[3 + 3], 1.0);
            assert_eq!(report(&top).edges, [3.0, 1.0, 0.0]);
        }
        for [cone, _] in meetings(13, 6, 0, [2.5 * PI, under_circle(2.0) + 1.0]) {
            assert_eq!(summary(&cone)[3 + 2], 1.0);
        }
        let ring = PI / 2.0 * (9.0 * PI / 4.0 + half);
        for [torus, _] in meetings(14, 6, 0, [ring, under_circle(4.0) + 1.0]) {
            assert_eq!(summary(&torus)[3 + 4], 1.0);
        }
    }

    /// Past either end of a freeform profile y = 3t(1-t)(1-2t), x = 3t: Smooth is the same
    /// cubic (y = 20/9 at t = 4/3), Line its tangent (y = 1).
    #[test]
    fn a_freeform_profile_is_carried_on_exactly() {
        for plane in [25, 26] {
            for (line, reached) in [(0, 20.0 / 9.0), (1, 1.0)] {
                let (a, b) = (fixture(7), fixture(plane));
                let mut made = 0;
                for (ea, eb) in (0..16).map(|k| (k / 4, k % 4)) {
                    let pair = [0, 1].map(|which| connect_style(&a, ea, &b, eb, line, which));
                    let [Ok(wall), Ok(flat)] = pair else {
                        continue;
                    };
                    let area = report(&flat).area;
                    assert!((area - 2.0 * (7.0 - reached)).abs() < NEAR, "{area}");
                    let (new, old) = (report(&wall), report(&a));
                    assert_eq!(new.edges, [2.0, 0.0, 2.0]);
                    assert!(new.normal[1] * old.normal[1] > 0.0, "its front stays");
                    made += 1;
                }
                assert!(made > 0, "{plane} {line}");
            }
        }
    }

    /// Two curved surfaces round one axis meet in a circle.
    #[test]
    fn a_cylinder_and_a_sphere_meet_in_a_circle() {
        let (root, half) = (3f64.sqrt(), 0.5f64.sqrt());
        let want = [PI / 2.0 * (3.0 - root), 2.0 * PI * (root / 2.0 + half)];
        for [wall, ball] in meetings(15, 10, 0, want) {
            assert_eq!(report(&wall).edges, [2.0, 2.0, 0.0]);
            assert_eq!(report(&ball).edges, [0.0, 4.0, 0.0]);
        }
    }

    /// Surfaces that reach past each other are cut back.
    #[test]
    fn surfaces_past_each_other_are_cut_back() {
        meetings(5, 19, 0, [PI, under_circle(2.0) + 1.0]);
        for [_, floor] in meetings(5, 20, 0, [PI, under_circle(2.0) + 1.0]) {
            assert_eq!(report(&floor).edges, [3.0, 1.0, 0.0]);
        }
    }

    #[test]
    fn curved_pairs_are_refused_by_reason() {
        let all = |a: u32, b: u32, line: u32| {
            let (a, b) = (fixture(a), fixture(b));
            let mut out = Vec::new();
            for ea in 0..edge_count(&a) {
                for eb in 0..edge_count(&b) {
                    out.push(match connect_style(&a, ea, &b, eb, line, 0) {
                        Ok(_) => 0,
                        Err((status, reason)) => {
                            assert_eq!(status, ERROR_POLICY_REFUSED, "{ea} {eb}");
                            reason
                        }
                    });
                }
            }
            out
        };
        #[track_caller]
        fn only(v: Vec<i32>, want: i32) {
            assert!(v.iter().all(|r| *r == want), "{v:?}");
        }
        only(all(5, 16, 0), REASON_NO_EXACT_CURVE);
        only(all(17, 6, 0), REASON_CLOSED_OR_POINT);
        only(all(5, 18, 0), REASON_OUT_OF_REACH);
        only(all(10, 11, 1), REASON_NO_STRAIGHT_EXTENSION);
        assert!(all(5, 21, 0).contains(&REASON_CROSSES_EDGE));
        assert!(all(5, 22, 0).contains(&REASON_MEET_ALREADY));
        assert!(all(5, 9, 0).contains(&REASON_OUT_OF_REACH));
        // Past the apex of a cone; and a floor on the other side of the wall's circle.
        only(all(13, 23, 0), REASON_OUT_OF_REACH);
        only(all(5, 27, 0), REASON_OUT_OF_REACH);
        only(all(24, 6, 0), REASON_NOT_IMPLEMENTED_KIND);
        // What the command made itself: a wall with a slanted top, a floor with a round side.
        let (wall, slope, floor) = (fixture(5), fixture(12), fixture(6));
        let pairs = || (0..16).map(|k| (k / 4, k % 4));
        let slanted = pairs().find_map(|(x, y)| connect(&wall, x, &slope, y, 0).ok());
        assert_eq!(
            connect(&slanted.unwrap(), 0, &floor, 0, 0),
            Err((ERROR_POLICY_REFUSED, REASON_TRIMMED))
        );
        let round = pairs()
            .find_map(|(x, y)| {
                connect(&wall, x, &floor, y, 0).ok()?;
                connect(&wall, x, &floor, y, 1).ok()
            })
            .unwrap();
        let reasons: Vec<_> = (0..4).map(|e| connect(&round, e, &wall, 0, 0)).collect();
        assert!(reasons.contains(&Err((ERROR_POLICY_REFUSED, REASON_EDGE_NOT_STRAIGHT))));
        assert_eq!(
            connect(&fixture(5), 9, &fixture(6), 0, 0),
            Err((ERROR_POLICY_REFUSED, REASON_NO_SUCH_EDGE))
        );
    }
}
