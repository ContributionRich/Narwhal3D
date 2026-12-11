//! Dynamic tangent and perpendicular (ortho) tracking-line solver for `Polyline` (`Helpers=Yes`).
//!
//! Given the previous segment (`prev -> last`), the current cursor point, the active
//! construction plane frame (`plane_x`, `plane_y`, `plane_z`), and a world-space snap
//! aperture, computes:
//! - Display-only tracking-line segments passing through `last` along the segment tangent
//!   and perpendicular to it in the construction plane.
//! - The snapped cursor point when the cursor lies within `aperture` of either tracking line
//!   (closest line wins; exact ties prefer tangent deterministically).
//!
//! Status codes for the C ABI packet entry point:
//! - `0`: helpers computed and written to output fields.
//! - `1`: degenerate segment or plane frame (no helpers available; no writes).
//! - `-1`: null, misaligned, address-overflowing, or wrong-`byte_size` packet (no writes).
//! - `-2`: non-finite input, nonzero reserved flags, or negative aperture/extent (no writes).
//! - `-3`: non-finite output overflow (no writes).

type Vec3 = [f64; 3];

pub const SNAP_NONE: u32 = 0;
pub const SNAP_TANGENT: u32 = 1;
pub const SNAP_PERP: u32 = 2;

const EPS: f64 = 1e-12;

fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: Vec3, s: f64) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: Vec3) -> f64 {
    dot(a, a).sqrt()
}

fn unit(a: Vec3) -> Option<Vec3> {
    let n = norm(a);
    if !n.is_finite() || n < EPS {
        None
    } else {
        Some([a[0] / n, a[1] / n, a[2] / n])
    }
}

fn vec3_finite(v: Vec3) -> bool {
    v[0].is_finite() && v[1].is_finite() && v[2].is_finite()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PolylineHelpersInput {
    pub prev: Vec3,
    pub last: Vec3,
    pub cursor: Vec3,
    pub plane_x: Vec3,
    pub plane_y: Vec3,
    pub plane_z: Vec3,
    pub aperture: f64,
    pub min_extent: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PolylineHelpersOutput {
    pub snapped_point: Vec3,
    pub tangent_start: Vec3,
    pub tangent_end: Vec3,
    pub perp_start: Vec3,
    pub perp_end: Vec3,
    pub snap_kind: u32,
    pub segment_count: u32,
}

fn project_onto_line(origin: Vec3, dir: Vec3, point: Vec3) -> (Vec3, f64) {
    let rel = sub(point, origin);
    let t = dot(rel, dir);
    let closest = add(origin, scale(dir, t));
    let dist = norm(sub(point, closest));
    (closest, dist)
}

/// Evaluate dynamic tangent and perpendicular tracking lines and optional cursor snap.
pub fn evaluate(input: &PolylineHelpersInput) -> Result<Option<PolylineHelpersOutput>, i32> {
    if !vec3_finite(input.prev)
        || !vec3_finite(input.last)
        || !vec3_finite(input.cursor)
        || !vec3_finite(input.plane_x)
        || !vec3_finite(input.plane_y)
        || !vec3_finite(input.plane_z)
        || !input.aperture.is_finite()
        || !input.min_extent.is_finite()
        || input.aperture < 0.0
        || input.min_extent < 0.0
    {
        return Err(-2);
    }

    let seg = sub(input.last, input.prev);
    let seg_len = norm(seg);
    let Some(tangent) = unit(seg) else {
        return Ok(None);
    };

    // Perpendicular in the plane of `tangent` and the active CPlane normal, with
    // deterministic fallbacks when the segment is parallel to the CPlane normal.
    let perp = unit(cross(input.plane_z, tangent))
        .or_else(|| unit(cross(input.plane_x, tangent)))
        .or_else(|| unit(cross(input.plane_y, tangent)));
    let Some(perp) = perp else {
        return Ok(None);
    };

    let cursor_dist = norm(sub(input.cursor, input.last));
    let base_extent = seg_len.max(cursor_dist).max(1.0) * 2.0;
    let half_len = if input.min_extent > 0.0 {
        input.min_extent.max(cursor_dist * 1.25)
    } else {
        base_extent
    };

    let tangent_start = sub(input.last, scale(tangent, half_len));
    let tangent_end = add(input.last, scale(tangent, half_len));
    let perp_start = sub(input.last, scale(perp, half_len));
    let perp_end = add(input.last, scale(perp, half_len));

    let mut snapped_point = input.cursor;
    let mut snap_kind = SNAP_NONE;

    if input.aperture > 0.0 {
        let (tan_pt, tan_dist) = project_onto_line(input.last, tangent, input.cursor);
        let (perp_pt, perp_dist) = project_onto_line(input.last, perp, input.cursor);

        let tan_hit = tan_dist <= input.aperture;
        let perp_hit = perp_dist <= input.aperture;

        match (tan_hit, perp_hit) {
            (true, true) => {
                if perp_dist + EPS < tan_dist {
                    snapped_point = perp_pt;
                    snap_kind = SNAP_PERP;
                } else {
                    snapped_point = tan_pt;
                    snap_kind = SNAP_TANGENT;
                }
            }
            (true, false) => {
                snapped_point = tan_pt;
                snap_kind = SNAP_TANGENT;
            }
            (false, true) => {
                snapped_point = perp_pt;
                snap_kind = SNAP_PERP;
            }
            (false, false) => {}
        }
    }

    let out = PolylineHelpersOutput {
        snapped_point,
        tangent_start,
        tangent_end,
        perp_start,
        perp_end,
        snap_kind,
        segment_count: 2,
    };

    if !vec3_finite(out.snapped_point)
        || !vec3_finite(out.tangent_start)
        || !vec3_finite(out.tangent_end)
        || !vec3_finite(out.perp_start)
        || !vec3_finite(out.perp_end)
    {
        return Err(-3);
    }

    Ok(Some(out))
}

/// Fixed typed C-ABI packet for `Polyline` dynamic helper lines and cursor snapping.
/// Header (`byte_size`) is checked before reading the remaining fields; no state is retained.
#[repr(C)]
pub struct PolylineHelpersPacketV1 {
    pub byte_size: u32,
    pub flags: u32,
    pub prev: [f64; 3],
    pub last: [f64; 3],
    pub cursor: [f64; 3],
    pub plane_x: [f64; 3],
    pub plane_y: [f64; 3],
    pub plane_z: [f64; 3],
    pub aperture: f64,
    pub min_extent: f64,
    pub snapped_point: [f64; 3],
    pub tangent_start: [f64; 3],
    pub tangent_end: [f64; 3],
    pub perp_start: [f64; 3],
    pub perp_end: [f64; 3],
    pub snap_kind: u32,
    pub segment_count: u32,
}

#[cfg_attr(feature = "c-abi", no_mangle)]
pub extern "C" fn narwhal_pure_core_polyline_helpers_v1_capability() -> u32 {
    std::mem::size_of::<PolylineHelpersPacketV1>() as u32
}

/// # Safety
/// An aligned non-null pointer must reference at least a readable 4-byte `byte_size`
/// header; when `byte_size` equals `size_of::<PolylineHelpersPacketV1>()`, it must
/// reference a complete live packet with exclusive writable output access. Null,
/// misaligned, overflowing, or wrong-size packets are refused with no writes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_polyline_helpers_v1(
    packet: *mut PolylineHelpersPacketV1,
) -> i32 {
    let start = packet as usize;
    let expected = std::mem::size_of::<PolylineHelpersPacketV1>();
    if packet.is_null()
        || !start.is_multiple_of(std::mem::align_of::<PolylineHelpersPacketV1>())
        || start.checked_add(expected).is_none()
    {
        return -1;
    }
    let declared = unsafe { std::ptr::addr_of!((*packet).byte_size).read() };
    if declared != expected as u32 {
        return -1;
    }
    let flags = unsafe { std::ptr::addr_of!((*packet).flags).read() };
    if flags != 0 {
        return -2;
    }

    let input = unsafe {
        PolylineHelpersInput {
            prev: std::ptr::addr_of!((*packet).prev).read(),
            last: std::ptr::addr_of!((*packet).last).read(),
            cursor: std::ptr::addr_of!((*packet).cursor).read(),
            plane_x: std::ptr::addr_of!((*packet).plane_x).read(),
            plane_y: std::ptr::addr_of!((*packet).plane_y).read(),
            plane_z: std::ptr::addr_of!((*packet).plane_z).read(),
            aperture: std::ptr::addr_of!((*packet).aperture).read(),
            min_extent: std::ptr::addr_of!((*packet).min_extent).read(),
        }
    };

    match evaluate(&input) {
        Ok(Some(out)) => {
            unsafe {
                std::ptr::addr_of_mut!((*packet).snapped_point).write(out.snapped_point);
                std::ptr::addr_of_mut!((*packet).tangent_start).write(out.tangent_start);
                std::ptr::addr_of_mut!((*packet).tangent_end).write(out.tangent_end);
                std::ptr::addr_of_mut!((*packet).perp_start).write(out.perp_start);
                std::ptr::addr_of_mut!((*packet).perp_end).write(out.perp_end);
                std::ptr::addr_of_mut!((*packet).snap_kind).write(out.snap_kind);
                std::ptr::addr_of_mut!((*packet).segment_count).write(out.segment_count);
            }
            0
        }
        Ok(None) => 1,
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world_xy_input(prev: Vec3, last: Vec3, cursor: Vec3, aperture: f64) -> PolylineHelpersInput {
        PolylineHelpersInput {
            prev,
            last,
            cursor,
            plane_x: [1.0, 0.0, 0.0],
            plane_y: [0.0, 1.0, 0.0],
            plane_z: [0.0, 0.0, 1.0],
            aperture,
            min_extent: 0.0,
        }
    }

    fn assert_close(actual: Vec3, expected: Vec3, tol: f64) {
        for i in 0..3 {
            assert!(
                (actual[i] - expected[i]).abs() <= tol,
                "axis {i}: actual {:?} vs expected {:?}",
                actual,
                expected
            );
        }
    }

    #[test]
    fn tangent_snap_and_outside_aperture_on_x_segment() {
        // Segment (0,0,0) -> (10,0,0): tangent along X through (10,0,0), perp along Y through (10,0,0).
        let out = evaluate(&world_xy_input(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [14.0, 0.2, 0.0],
            0.5,
        ))
        .expect("valid input")
        .expect("non-degenerate segment");

        assert_eq!(out.segment_count, 2);
        assert_eq!(out.snap_kind, SNAP_TANGENT);
        assert_close(out.snapped_point, [14.0, 0.0, 0.0], 1e-12);

        // Tangent segment passes through (10,0,0) along X.
        let t_dir = unit(sub(out.tangent_end, out.tangent_start)).expect("non-zero tangent");
        assert_close(t_dir, [1.0, 0.0, 0.0], 1e-12);
        assert!((out.tangent_start[1]).abs() <= 1e-12 && (out.tangent_end[1]).abs() <= 1e-12);
        assert!(out.tangent_start[0] < 10.0 && out.tangent_end[0] > 10.0);

        // Perpendicular segment passes through (10,0,0) along Y.
        let p_dir = unit(sub(out.perp_end, out.perp_start)).expect("non-zero perp");
        assert_close(p_dir, [0.0, 1.0, 0.0], 1e-12);
        assert!(
            (out.perp_start[0] - 10.0).abs() <= 1e-12 && (out.perp_end[0] - 10.0).abs() <= 1e-12
        );
        assert!(out.perp_start[1] < 0.0 && out.perp_end[1] > 0.0);

        // Cursor outside aperture is unchanged.
        let miss = evaluate(&world_xy_input(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [14.0, 1.2, 0.0],
            0.5,
        ))
        .expect("valid input")
        .expect("non-degenerate segment");
        assert_eq!(miss.snap_kind, SNAP_NONE);
        assert_close(miss.snapped_point, [14.0, 1.2, 0.0], 1e-12);
    }

    #[test]
    fn perpendicular_snap_near_y_line() {
        // Mutation witness: dropping the perpendicular helper must break this test.
        let out = evaluate(&world_xy_input(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.2, 4.0, 0.0],
            0.5,
        ))
        .expect("valid input")
        .expect("non-degenerate segment");

        assert_eq!(out.segment_count, 2);
        assert_eq!(out.snap_kind, SNAP_PERP);
        assert_close(out.snapped_point, [10.0, 4.0, 0.0], 1e-12);

        // Negative-Y side also snaps onto X=10.
        let neg = evaluate(&world_xy_input(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [9.75, -4.0, 0.0],
            0.5,
        ))
        .expect("valid input")
        .expect("non-degenerate segment");
        assert_eq!(neg.snap_kind, SNAP_PERP);
        assert_close(neg.snapped_point, [10.0, -4.0, 0.0], 1e-12);

        // Outside aperture near Y line stays unchanged.
        let miss = evaluate(&world_xy_input(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.8, 4.0, 0.0],
            0.5,
        ))
        .expect("valid input")
        .expect("non-degenerate segment");
        assert_eq!(miss.snap_kind, SNAP_NONE);
        assert_close(miss.snapped_point, [10.8, 4.0, 0.0], 1e-12);
    }

    #[test]
    fn angled_segment_and_non_xy_cplane() {
        // 3-4-5 angled segment in XY: t = (0.6, 0.8, 0), p = (-0.8, 0.6, 0).
        let cursor = [
            6.0 + 5.0 * (-0.8) + 0.1 * 0.6,
            8.0 + 5.0 * 0.6 + 0.1 * 0.8,
            0.0,
        ];
        let out = evaluate(&world_xy_input(
            [0.0, 0.0, 0.0],
            [6.0, 8.0, 0.0],
            cursor,
            0.3,
        ))
        .expect("valid")
        .expect("helpers");
        assert_eq!(out.snap_kind, SNAP_PERP);
        assert_close(out.snapped_point, [2.0, 11.0, 0.0], 1e-11);

        // Front CPlane (XZ plane, normal = (0, -1, 0)): segment along X -> perp along Z.
        let front = PolylineHelpersInput {
            prev: [0.0, 0.0, 0.0],
            last: [10.0, 0.0, 0.0],
            cursor: [10.15, 0.0, 4.0],
            plane_x: [1.0, 0.0, 0.0],
            plane_y: [0.0, 0.0, 1.0],
            plane_z: [0.0, -1.0, 0.0],
            aperture: 0.5,
            min_extent: 0.0,
        };
        let out_front = evaluate(&front).expect("valid").expect("helpers");
        assert_eq!(out_front.snap_kind, SNAP_PERP);
        assert_close(out_front.snapped_point, [10.0, 0.0, 4.0], 1e-12);
    }

    #[test]
    fn vertical_segment_parallel_to_cplane_normal_uses_orthogonal_fallback() {
        let out = evaluate(&world_xy_input(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 10.0],
            [0.1, 4.0, 10.0],
            0.5,
        ))
        .expect("valid")
        .expect("helpers");
        let t_dir = unit(sub(out.tangent_end, out.tangent_start)).expect("t");
        let p_dir = unit(sub(out.perp_end, out.perp_start)).expect("p");
        assert!(dot(t_dir, p_dir).abs() <= 1e-12);
        assert_eq!(out.snap_kind, SNAP_PERP);
        assert_close(out.snapped_point, [0.0, 4.0, 10.0], 1e-12);
    }

    #[test]
    fn tie_breaking_zero_aperture_and_degenerate_segment() {
        // Equidistant from tangent and perp -> deterministically prefers tangent.
        let tie = evaluate(&world_xy_input(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.1, 0.1, 0.0],
            0.5,
        ))
        .expect("valid")
        .expect("helpers");
        assert_eq!(tie.snap_kind, SNAP_TANGENT);
        assert_close(tie.snapped_point, [10.1, 0.0, 0.0], 1e-12);

        // Zero aperture still generates display helper segments without snapping.
        let display_only = evaluate(&world_xy_input(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [14.0, 0.2, 0.0],
            0.0,
        ))
        .expect("valid")
        .expect("helpers");
        assert_eq!(display_only.segment_count, 2);
        assert_eq!(display_only.snap_kind, SNAP_NONE);
        assert_close(display_only.snapped_point, [14.0, 0.2, 0.0], 1e-12);

        // Degenerate zero-length segment yields None (status 1).
        let degen = evaluate(&world_xy_input(
            [5.0, 5.0, 0.0],
            [5.0, 5.0, 0.0],
            [8.0, 5.0, 0.0],
            0.5,
        ))
        .expect("valid");
        assert!(degen.is_none());
    }

    #[test]
    fn ffi_packet_roundtrip_and_safety_refusals() {
        let cap = narwhal_pure_core_polyline_helpers_v1_capability();
        assert_eq!(cap as usize, std::mem::size_of::<PolylineHelpersPacketV1>());

        // Null pointer refused.
        assert_eq!(
            unsafe { narwhal_pure_core_polyline_helpers_v1(std::ptr::null_mut()) },
            -1
        );

        // Misaligned pointer refused.
        let mut raw = [0u8; std::mem::size_of::<PolylineHelpersPacketV1>() + 16];
        let misaligned = unsafe { raw.as_mut_ptr().add(1) } as *mut PolylineHelpersPacketV1;
        assert_eq!(
            unsafe { narwhal_pure_core_polyline_helpers_v1(misaligned) },
            -1
        );

        let mut pkt = PolylineHelpersPacketV1 {
            byte_size: cap,
            flags: 0,
            prev: [0.0, 0.0, 0.0],
            last: [10.0, 0.0, 0.0],
            cursor: [14.0, 0.2, 0.0],
            plane_x: [1.0, 0.0, 0.0],
            plane_y: [0.0, 1.0, 0.0],
            plane_z: [0.0, 0.0, 1.0],
            aperture: 0.5,
            min_extent: 0.0,
            snapped_point: [99.0, 99.0, 99.0],
            tangent_start: [0.0; 3],
            tangent_end: [0.0; 3],
            perp_start: [0.0; 3],
            perp_end: [0.0; 3],
            snap_kind: 77,
            segment_count: 77,
        };

        // Wrong byte_size refused with no writes.
        pkt.byte_size = cap - 4;
        assert_eq!(
            unsafe { narwhal_pure_core_polyline_helpers_v1(&mut pkt) },
            -1
        );
        assert_eq!(pkt.snapped_point, [99.0, 99.0, 99.0]);
        assert_eq!(pkt.snap_kind, 77);
        pkt.byte_size = cap;

        // Nonzero flags refused with no writes.
        pkt.flags = 1;
        assert_eq!(
            unsafe { narwhal_pure_core_polyline_helpers_v1(&mut pkt) },
            -2
        );
        assert_eq!(pkt.snapped_point, [99.0, 99.0, 99.0]);
        pkt.flags = 0;

        // Negative aperture refused with no writes.
        pkt.aperture = -0.1;
        assert_eq!(
            unsafe { narwhal_pure_core_polyline_helpers_v1(&mut pkt) },
            -2
        );
        assert_eq!(pkt.snapped_point, [99.0, 99.0, 99.0]);
        pkt.aperture = 0.5;

        // NaN cursor refused with no writes.
        pkt.cursor[0] = f64::NAN;
        assert_eq!(
            unsafe { narwhal_pure_core_polyline_helpers_v1(&mut pkt) },
            -2
        );
        assert_eq!(pkt.snapped_point, [99.0, 99.0, 99.0]);
        pkt.cursor = [14.0, 0.2, 0.0];

        // Degenerate segment returns 1 with no writes.
        pkt.prev = [10.0, 0.0, 0.0];
        assert_eq!(
            unsafe { narwhal_pure_core_polyline_helpers_v1(&mut pkt) },
            1
        );
        assert_eq!(pkt.snapped_point, [99.0, 99.0, 99.0]);
        pkt.prev = [0.0, 0.0, 0.0];

        // Valid round-trip succeeds.
        assert_eq!(
            unsafe { narwhal_pure_core_polyline_helpers_v1(&mut pkt) },
            0
        );
        assert_eq!(pkt.snap_kind, SNAP_TANGENT);
        assert_eq!(pkt.segment_count, 2);
        assert_close(pkt.snapped_point, [14.0, 0.0, 0.0], 1e-12);
    }
}
