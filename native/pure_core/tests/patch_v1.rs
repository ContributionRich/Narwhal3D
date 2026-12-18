//! Independent C ABI witness for the shared continuity engine.
//!
//! Expected values are closed-form literals for a unit planar square, never
//! produced by the code under test. The capacity query, success path, and
//! refusal atomicity are checked through the actual exported symbol.

use narwhal_pure_core::patch::narwhal_pure_core_boundary_patch_v1;

fn square(n: usize) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<usize>) {
    let corners = [
        ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        ([1.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
        ([1.0, 1.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [0.0, 0.0, 0.0]),
    ];
    let mut points = Vec::new();
    let mut tangents = Vec::new();
    let mut curvatures = Vec::new();
    let mut offsets = vec![0usize];
    for (a, b) in corners {
        let direction = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        for i in 0..n {
            let t = i as f64 / (n - 1) as f64;
            points.extend([
                a[0] + direction[0] * t,
                a[1] + direction[1] * t,
                a[2] + direction[2] * t,
            ]);
            tangents.extend(direction);
            curvatures.extend([0.0, 0.0, 0.0]);
        }
        offsets.push(points.len() / 3);
    }
    (points, tangents, curvatures, offsets)
}

#[test]
fn boundary_patch_abi_query_success_and_refusal_are_witnessed() {
    let n = 9;
    let (points, tangents, curvatures, offsets) = square(n);
    let codes = [0u8; 4];
    let flips = [0u8; 4];
    let present = [0u8; 4];
    let mut degree = 0xA5u32;
    let mut spans = 0xA5u32;
    let mut collapsed = 0xA5u8;
    let mut control_len = 0usize;
    let mut knots_len = 0usize;
    let mut reports = [-7.0f64; 12];

    // Capacity query writes only the two lengths and refuses data buffers.
    let query = unsafe {
        narwhal_pure_core_boundary_patch_v1(
            4,
            codes.as_ptr(),
            flips.as_ptr(),
            present.as_ptr(),
            offsets.as_ptr(),
            points.as_ptr(),
            tangents.as_ptr(),
            curvatures.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1e-9,
            n as u32,
            4,
            &mut degree,
            &mut spans,
            &mut collapsed,
            &mut control_len,
            std::ptr::null_mut(),
            &mut knots_len,
            std::ptr::null_mut(),
            reports.as_mut_ptr(),
        )
    };
    assert_eq!(query, 4, "capacity query status");
    assert_eq!(control_len, 49, "(4 spans + degree 3)^2 control points");
    assert_eq!(knots_len, 11, "(4 spans + 2*degree + 1) knots");
    assert_eq!(degree, 0xA5);
    assert_eq!(spans, 0xA5);
    assert_eq!(collapsed, 0xA5);
    assert_eq!(reports, [-7.0f64; 12]);

    let mut control = vec![0.0f64; control_len * 3];
    let mut knots = vec![0.0f64; knots_len];
    let ok = unsafe {
        narwhal_pure_core_boundary_patch_v1(
            4,
            codes.as_ptr(),
            flips.as_ptr(),
            present.as_ptr(),
            offsets.as_ptr(),
            points.as_ptr(),
            tangents.as_ptr(),
            curvatures.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1e-9,
            n as u32,
            4,
            &mut degree,
            &mut spans,
            &mut collapsed,
            &mut control_len,
            control.as_mut_ptr(),
            &mut knots_len,
            knots.as_mut_ptr(),
            reports.as_mut_ptr(),
        )
    };
    assert_eq!(ok, 0);
    assert_eq!(degree, 3);
    assert_eq!(spans, 1);
    assert_eq!(collapsed, 0);
    assert_eq!(control_len, 16);
    assert_eq!(knots_len, 8);
    assert_eq!(knots[8..].iter().copied().sum::<f64>(), 0.0); // unused capacity untouched
    assert!(knots[..8].iter().all(|value| value.is_finite()));
    for j in 0..4 {
        for i in 0..4 {
            assert!((control[(j * 4 + i) * 3] - i as f64 / 3.0).abs() < 1e-9);
            assert!((control[(j * 4 + i) * 3 + 1] - j as f64 / 3.0).abs() < 1e-9);
            assert!(control[(j * 4 + i) * 3 + 2].abs() < 1e-9);
        }
    }
    assert!(reports.iter().take(12).all(|v| *v < 1e-9));

    // Mutation witness: an open loop is refused and no output is touched.
    let mut broken = points.clone();
    // Move the first edge's real end far from the second edge's start.
    broken[(n - 1) * 3] = 5.0;
    let mut bad_control = vec![9.0f64; 49 * 3];
    let mut bad_knots = vec![9.0f64; 11];
    let mut bad_reports = [9.0f64; 12];
    let mut bad_degree = 77u32;
    let mut bad_spans = 77u32;
    let mut bad_collapsed = 77u8;
    let mut bad_control_len = 49usize;
    let mut bad_knots_len = 11usize;
    let refused = unsafe {
        narwhal_pure_core_boundary_patch_v1(
            4,
            codes.as_ptr(),
            flips.as_ptr(),
            present.as_ptr(),
            offsets.as_ptr(),
            broken.as_ptr(),
            tangents.as_ptr(),
            curvatures.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1e-9,
            n as u32,
            4,
            &mut bad_degree,
            &mut bad_spans,
            &mut bad_collapsed,
            &mut bad_control_len,
            bad_control.as_mut_ptr(),
            &mut bad_knots_len,
            bad_knots.as_mut_ptr(),
            bad_reports.as_mut_ptr(),
        )
    };
    assert_eq!(refused, -5, "an unclosed loop refuses by code");
    assert_eq!(bad_control, vec![9.0f64; 49 * 3]);
    assert_eq!(bad_knots, vec![9.0f64; 11]);
    assert_eq!(bad_reports, [9.0f64; 12]);
    assert_eq!(bad_degree, 77);
    assert_eq!(bad_spans, 77);
    assert_eq!(bad_collapsed, 77);
}
