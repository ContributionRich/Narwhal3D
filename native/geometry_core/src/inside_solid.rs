//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `SelVolumeObject`'s test (`cpp/inside_solid.inc`): which exact shapes, points,
//! polylines and triangles lie completely inside one closed solid. Exact point-in-solid,
//! exact distances and, where something touches the boundary, an exact Boolean; what the
//! kernel cannot decide is reported, never guessed.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_inside_solid(
        solid: *const u8,
        solid_length: usize,
        kinds: *const u8,
        lengths: *const usize,
        count: usize,
        data: *const u8,
        tolerance: f64,
        out: *mut u8,
        reason: *mut i32,
    ) -> i32;
}

/// The kinds of a part: a BinTools shape, or f64 `x, y, z` triples.
pub const PART_SHAPE: u8 = 0;
pub const PART_POINTS: u8 = 1;
pub const PART_POLYLINE: u8 = 2;
/// Three points for each triangle.
pub const PART_TRIANGLES: u8 = 3;

/// The answers.
pub const OUTSIDE: u8 = 0;
pub const INSIDE: u8 = 1;
pub const UNDECIDED: u8 = 2;

/// Refusal reason written to `*reason` with `ERROR_POLICY_REFUSED`.
pub const REASON_NOT_SOLID: i32 = 1;

/// For each of `count` parts, `out` says whether it lies completely inside the closed
/// solid `solid` (BinTools). Part `i` is `kinds[i]` with the next `lengths[i]` bytes of
/// `data`. What lies within `tolerance` of the boundary counts as inside. Returns 0 or an
/// error code; `out` is only written on success.
/// # Safety
/// `solid` and `data` readable for their lengths, `kinds` and `lengths` for `count`
/// entries; `out` writable for `count` bytes, `reason` writable; the spans must not overlap.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_inside_solid_v1(
    solid: *const u8,
    solid_length: usize,
    kinds: *const u8,
    lengths: *const usize,
    count: usize,
    data: *const u8,
    data_length: usize,
    tolerance: f64,
    out: *mut u8,
    reason: *mut i32,
) -> i32 {
    if solid_length == 0 || solid_length > MAX_BUFFER_BYTES || count > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED as i32;
    }
    if !span_metadata_is_valid(solid, solid_length)
        || reason.is_null()
        || !(tolerance > 0.0 && tolerance.is_finite())
        || (count != 0
            && (kinds.is_null() || lengths.is_null() || !lengths.is_aligned() || out.is_null()))
        || (data_length != 0 && !span_metadata_is_valid(data, data_length))
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    if count == 0 {
        return 0;
    }
    let lengths = unsafe { std::slice::from_raw_parts(lengths, count) };
    let total = lengths
        .iter()
        .try_fold(0usize, |sum, length| sum.checked_add(*length));
    if total != Some(data_length) || lengths.contains(&0) {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut answers = vec![UNDECIDED; count];
        let status = unsafe {
            narwhal_occt_adapter_inside_solid(
                solid,
                solid_length,
                kinds,
                lengths.as_ptr(),
                count,
                data,
                tolerance,
                answers.as_mut_ptr(),
                reason,
            )
        };
        if status == ADAPTER_OK {
            unsafe { ptr::copy_nonoverlapping(answers.as_ptr(), out, count) };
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

    const TOLERANCE: f64 = 1e-3;

    fn two_pass(call: impl Fn(*mut u8, usize) -> i64) -> Vec<u8> {
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        out
    }

    fn fixture(kind: u32) -> Vec<u8> {
        two_pass(|o, c| unsafe {
            crate::face_edit::narwhal_geometry_core_face_edit_fixture_v1(kind, o, c)
        })
    }

    /// The recipe `body` (without braces) moved by `at`.
    fn solid(body: &str, at: [f64; 3]) -> Vec<u8> {
        let [x, y, z] = at;
        let recipe = format!("{{{body},\"xform\":[1,0,0,{x},0,1,0,{y},0,0,1,{z},0,0,0,1]}}");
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

    fn block(d: [f64; 3], at: [f64; 3]) -> Vec<u8> {
        let [x, y, z] = d;
        solid(
            &format!("\"kind\":\"box\",\"dx\":{x},\"dy\":{y},\"dz\":{z}"),
            at,
        )
    }

    fn ball(r: f64, at: [f64; 3]) -> Vec<u8> {
        solid(&format!("\"kind\":\"sphere\",\"radius\":{r}"), at)
    }

    /// The 10 x 10 x 10 box from the origin.
    fn room() -> Vec<u8> {
        block([10.0; 3], [0.0; 3])
    }

    fn points(p: &[[f64; 3]]) -> Vec<u8> {
        p.iter().flatten().flat_map(|v| v.to_ne_bytes()).collect()
    }

    fn ask(container: &[u8], parts: &[(u8, Vec<u8>)]) -> Result<Vec<u8>, (i32, i32)> {
        let kinds: Vec<u8> = parts.iter().map(|p| p.0).collect();
        let lengths: Vec<usize> = parts.iter().map(|p| p.1.len()).collect();
        let data: Vec<u8> = parts.iter().flat_map(|p| p.1.clone()).collect();
        let (mut out, mut reason) = (vec![9u8; parts.len()], 0);
        let status = unsafe {
            narwhal_geometry_core_inside_solid_v1(
                container.as_ptr(),
                container.len(),
                kinds.as_ptr(),
                lengths.as_ptr(),
                parts.len(),
                data.as_ptr(),
                data.len(),
                TOLERANCE,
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

    fn shapes(container: &[u8], parts: Vec<Vec<u8>>) -> Vec<u8> {
        let parts: Vec<_> = parts.into_iter().map(|p| (PART_SHAPE, p)).collect();
        ask(container, &parts).unwrap()
    }

    #[test]
    fn solids_are_inside_only_when_all_of_them_is() {
        let got = shapes(
            &room(),
            vec![
                ball(2.0, [5.0; 3]),
                ball(2.0, [50.0; 3]),
                ball(2.0, [9.0, 5.0, 5.0]),
                // Around the room.
                block([30.0; 3], [-10.0; 3]),
                // Half in; and one with only its middle in.
                block([4.0; 3], [8.0, 3.0, 3.0]),
                block([30.0, 1.0, 1.0], [-10.0, 5.0, 5.0]),
            ],
        );
        assert_eq!(got, [1, 0, 0, 0, 0, 0]);
    }

    /// Every corner of the bar is in the block, but its middle crosses the slot.
    #[test]
    fn a_crossing_between_the_corners_is_found() {
        let slotted = fixture(13); // 3 x 1 x 1 with a slot x 1..2, z 0.5..1
        let bar = |z: f64| block([2.6, 0.4, 0.1], [0.2, 0.3, z]);
        assert_eq!(shapes(&slotted, vec![bar(0.7), bar(0.2)]), [0, 1]);
        let line = |z: f64| points(&[[0.2, 0.5, z], [2.8, 0.5, z]]);
        let cloth = |z: f64| points(&[[0.2, 0.2, z], [2.8, 0.2, z], [2.8, 0.8, z]]);
        let parts = [
            (PART_POLYLINE, line(0.7)),
            (PART_POLYLINE, line(0.2)),
            // Its ends alone are in.
            (PART_POINTS, line(0.7)),
            (PART_TRIANGLES, cloth(0.7)),
            (PART_TRIANGLES, cloth(0.2)),
        ];
        assert_eq!(ask(&slotted, &parts).unwrap(), [0, 1, 1, 0, 1]);
    }

    /// The seam vertices of the ball are in; it bulges out at one side.
    #[test]
    fn a_curved_side_is_decided_exactly() {
        let ball_at = |x: f64| ball(2.0, [x, 5.0, 5.0]);
        let got = shapes(
            &room(),
            vec![ball_at(2.01), ball_at(1.99), ball_at(7.99), ball_at(8.01)],
        );
        assert_eq!(got, [1, 0, 1, 0]);
        // In a round container.
        let tank = solid("\"kind\":\"cylinder\",\"radius\":5,\"height\":10", [0.0; 3]);
        let got = shapes(
            &tank,
            vec![
                ball(2.0, [2.9, 0.0, 5.0]),
                ball(2.0, [3.1, 0.0, 5.0]),
                block([7.0, 7.0, 1.0], [-3.5, -3.5, 1.0]),
                block([7.2, 7.2, 1.0], [-3.6, -3.6, 1.0]),
            ],
        );
        assert_eq!(got, [1, 0, 1, 0]);
    }

    /// What lies on the boundary, within the tolerance, is inside.
    #[test]
    fn touching_the_boundary_from_inside_is_inside() {
        let got = shapes(
            &room(),
            vec![
                room(),
                block([3.0; 3], [0.0; 3]),
                block([3.0; 3], [7.0, 7.0, 3.0]),
                ball(2.0, [2.0, 5.0, 5.0]),
                block([3.0; 3], [7.0 + TOLERANCE / 2.0, 3.0, 3.0]),
                block([3.0; 3], [7.0 + TOLERANCE * 2.0, 3.0, 3.0]),
                // Outside, on a side.
                block([3.0; 3], [10.0, 3.0, 3.0]),
            ],
        );
        assert_eq!(got, [1, 1, 1, 1, 1, 0, 0]);
        let parts = [
            (PART_POINTS, points(&[[10.0, 5.0, 5.0]])),
            (PART_POINTS, points(&[[10.1, 5.0, 5.0]])),
            (PART_POLYLINE, points(&[[0.0; 3], [10.0, 10.0, 10.0]])),
            (PART_POLYLINE, points(&[[0.0; 3], [10.0, 0.0, 0.0]])),
            (
                PART_TRIANGLES,
                points(&[[0.0; 3], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]]),
            ),
        ];
        assert_eq!(ask(&room(), &parts).unwrap(), [1, 0, 1, 1, 1]);
        // Along the walls of the slot, and over its mouth.
        let slotted = fixture(13);
        let floor = points(&[[0.2, 0.5, 0.5], [2.8, 0.5, 0.5]]);
        let mouth = points(&[[0.2, 0.5, 1.0], [2.8, 0.5, 1.0]]);
        let parts = [(PART_POLYLINE, floor), (PART_POLYLINE, mouth)];
        assert_eq!(ask(&slotted, &parts).unwrap(), [1, 0]);
    }

    fn boxed(d: [f64; 3], at: [f64; 3]) -> String {
        let ([dx, dy, dz], [x, y, z]) = (d, at);
        let size = format!("\"dx\":{dx},\"dy\":{dy},\"dz\":{dz}");
        let xform = format!("[1,0,0,{x},0,1,0,{y},0,0,1,{z},0,0,0,1]");
        format!("{{\"kind\":\"box\",{size},\"xform\":{xform}}}")
    }

    fn cut(a: String, b: String) -> Vec<u8> {
        let op = "\"kind\":\"boolean\",\"op\":\"DIFFERENCE\"";
        solid(&format!("{op},\"a\":{a},\"b\":{b}"), [0.0; 3])
    }

    #[test]
    fn a_solid_around_a_void_is_not_inside() {
        let hollow = cut(boxed([10.0; 3], [0.0; 3]), boxed([2.0; 3], [4.0; 3]));
        let got = shapes(
            &hollow,
            vec![
                // In the void, around the void, beside it.
                ball(0.5, [5.0; 3]),
                ball(3.0, [5.0; 3]),
                ball(0.5, [1.5; 3]),
            ],
        );
        assert_eq!(got, [0, 0, 1]);
    }

    /// The border of a 4 x 4 square, in a slab: its corners are in, two sides cross a slot.
    #[test]
    fn a_wire_that_crosses_between_its_corners_is_found() {
        let sheet = fixture(1);
        let border = two_pass(|o, c| unsafe {
            crate::face_edit::narwhal_geometry_core_face_edit_v1(
                sheet.as_ptr(),
                sheet.len(),
                1,
                [0u32].as_ptr(),
                1,
                0.0,
                4,
                o,
                c,
            )
        });
        let slab = |slot: f64| {
            let whole = boxed([6.0, 6.0, 2.0], [-3.0, -3.0, -1.0]);
            cut(whole, boxed([1.0, 6.0, 2.0], [-0.5, -3.0, slot]))
        };
        assert_eq!(shapes(&slab(-0.5), vec![border.clone()]), [0]);
        assert_eq!(shapes(&slab(0.5), vec![border]), [1]);
    }

    /// A solid stored inside out holds the same things.
    #[test]
    fn a_solid_stored_inside_out_is_the_same_volume() {
        let mut inverted = room();
        let orientation = inverted.len() - 9;
        assert_eq!(inverted[orientation], 0, "forward");
        inverted[orientation] = 1;
        let parts = || vec![ball(2.0, [5.0; 3]), ball(2.0, [50.0; 3])];
        assert_eq!(shapes(&room(), parts()), [1, 0]);
        assert_eq!(shapes(&inverted, parts()), [1, 0]);
    }

    /// Triangles without area that touch the boundary are lines and points.
    #[test]
    fn triangles_without_area_are_decided_as_lines() {
        let slotted = fixture(13);
        let flat = |a: [f64; 3], b: [f64; 3]| (PART_TRIANGLES, points(&[a, b, a]));
        let parts = [
            flat([0.2, 0.5, 0.0], [2.8, 0.5, 0.0]),
            flat([0.2, 0.5, 0.7], [2.8, 0.5, 0.7]),
            flat([0.2, 0.5, 0.0], [0.2, 0.5, 0.0]),
        ];
        assert_eq!(ask(&slotted, &parts).unwrap(), [1, 0, 1]);
    }

    #[test]
    fn surfaces_and_bad_parts() {
        // A 4 x 4 sheet on z = 0 about the origin.
        let sheet = fixture(1);
        let around = block([6.0, 6.0, 2.0], [-3.0, -3.0, -1.0]);
        let beside = block([6.0, 6.0, 2.0], [-1.0, -3.0, -1.0]);
        assert_eq!(shapes(&around, vec![sheet.clone()]), [1]);
        assert_eq!(shapes(&beside, vec![sheet.clone()]), [0]);
        // One bad part leaves the others their answers.
        let parts = [
            (PART_SHAPE, b"no shape".to_vec()),
            (PART_POINTS, points(&[[f64::NAN, 0.0, 0.0]])),
            (PART_TRIANGLES, points(&[[5.0; 3], [6.0; 3]])),
            (7, points(&[[5.0; 3]])),
            (PART_POINTS, points(&[[5.0; 3]])),
            // Triangles without area are lines or points.
            (PART_TRIANGLES, points(&[[5.0; 3], [6.0; 3], [5.0; 3]])),
            (PART_TRIANGLES, points(&[[5.0; 3], [5.0; 3], [5.0; 3]])),
        ];
        let got = ask(&room(), &parts).unwrap();
        assert_eq!(got, [2, 2, 2, 2, 1, 1, 1]);
        let refused = (ERROR_POLICY_REFUSED as i32, REASON_NOT_SOLID);
        assert_eq!(ask(&sheet, &parts), Err(refused));
        assert!(ask(&room(), &[]).unwrap().is_empty());
        let empty = [(PART_POINTS, Vec::new())];
        let invalid = (ERROR_INVALID_ARGUMENT as i32, 0);
        assert_eq!(ask(&room(), &empty), Err(invalid));
    }

    /// A large mesh is looked at in groups; the one triangle that crosses is found.
    #[test]
    fn one_crossing_triangle_of_a_large_mesh_is_found() {
        let slotted = fixture(13);
        let mut cloth = Vec::new();
        for i in 0..20 {
            for k in 0..20 {
                let at = |i: i32, k: i32| {
                    let (u, v) = (f64::from(i) * 0.035, f64::from(k) * 0.035);
                    [0.15 + u, 0.15 + v, 0.7]
                };
                let (a, b, c, d) = (at(i, k), at(i + 1, k), at(i + 1, k + 1), at(i, k + 1));
                cloth.extend([a, b, c, a, c, d]);
            }
        }
        let mut torn = cloth.clone();
        torn.splice(
            300..300,
            [[0.5, 0.2, 0.7], [2.5, 0.2, 0.7], [2.5, 0.4, 0.7]],
        );
        let parts = [cloth, torn].map(|p| (PART_TRIANGLES, points(&p)));
        assert_eq!(ask(&slotted, &parts).unwrap(), [1, 0]);
    }
}
