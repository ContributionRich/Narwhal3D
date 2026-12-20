//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent literal controls, centre/radius verification, refusal, aliasing,
//! and transactional C ABI tests for `fillet_dynamic_preview`.

use narwhal_pure_core::detmath::DetMath;
use std::mem::MaybeUninit;
use std::ptr;

use narwhal_pure_core::curve_fillet::{self, Plane3, Primitive3};
use narwhal_pure_core::fillet_dynamic_preview::{
    arc_center_and_radius, fillet_arc_preview_packet, fillet_lines_preview_packet,
    fillet_primitives_preview_packet, narwhal_pure_core_fillet_dynamic_radius_v1,
    narwhal_pure_core_preview_fillet_arc_v1, narwhal_pure_core_preview_fillet_lines_v1,
    resolve_dynamic_radius, sample_fillet_arc, two_point_radius, FilletPreviewMetadata,
    DEFAULT_ARC_SEGMENTS, ERR_INPUT, ERR_NULL, ERR_OK, ERR_SIZE,
};

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[test]
fn two_point_radius_and_dynamic_gating() {
    let r = two_point_radius([1.0, 2.0, 3.0], [4.0, 6.0, 3.0]).expect("3-4-5 triangle distance");
    assert!((r - 5.0).abs() <= 1e-12);

    let r3d = two_point_radius([0.0, 0.0, 0.0], [1.0, 2.0, 2.0]).expect("1-2-2 -> 3");
    assert!((r3d - 3.0).abs() <= 1e-12);

    assert_eq!(
        two_point_radius([1.0, 1.0, 1.0], [1.0, 1.0, 1.0]),
        Err(ERR_INPUT)
    );
    assert_eq!(
        two_point_radius([f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0]),
        Err(ERR_INPUT)
    );

    // Dynamic=No gating always returns None for valid inputs.
    assert_eq!(
        resolve_dynamic_radius(false, Some([0.0, 0.0, 0.0]), Some([3.0, 0.0, 0.0]), 2.0),
        Ok(None)
    );
    assert_eq!(
        resolve_dynamic_radius(false, None, Some([3.0, 0.0, 0.0]), 2.0),
        Ok(None)
    );

    // Dynamic=Yes with two-point base + cursor resolves ||cursor - base||.
    assert_eq!(
        resolve_dynamic_radius(true, Some([0.0, 0.0, 0.0]), Some([0.0, 2.5, 0.0]), 1.0),
        Ok(Some(2.5))
    );
    // Coincident cursor while dragging yields None (no preview yet).
    assert_eq!(
        resolve_dynamic_radius(true, Some([1.0, 1.0, 0.0]), Some([1.0, 1.0, 0.0]), 1.0),
        Ok(None)
    );
    // Dynamic=Yes without base point resolves typed radius.
    assert_eq!(
        resolve_dynamic_radius(true, None, Some([9.0, 9.0, 0.0]), 1.75),
        Ok(Some(1.75))
    );
    assert_eq!(
        resolve_dynamic_radius(true, None, Some([9.0, 9.0, 0.0]), f64::INFINITY),
        Err(ERR_INPUT)
    );
}

#[test]
fn preview_matches_exact_fillet_lines_centre_and_radius_to_1e9() {
    let a0 = [0.0, 0.0, 0.0];
    let a1 = [10.0, 0.0, 0.0];
    let b0 = [0.0, 0.0, 0.0];
    let theta = std::f64::consts::FRAC_PI_3;
    let b1 = [10.0 * theta.dcos(), 10.0 * theta.dsin(), 0.0];

    let base = Some([1.0, 1.0, 0.0]);
    let cursor = Some([3.0, 1.0, 0.0]); // two-point radius = 2.0
    let expected = curve_fillet::fillet_lines(a0, a1, b0, b1, 2.0).expect("60-deg R2 fillet");

    let pkt = fillet_lines_preview_packet(
        a0,
        a1,
        b0,
        b1,
        true,
        base,
        cursor,
        1.0,
        true,
        DEFAULT_ARC_SEGMENTS,
    )
    .expect("dynamic preview packet");
    let rows = pkt.rows();
    assert_eq!(rows.len(), 3, "arc + two trimmed lines");

    let arc = &rows[0];
    assert_eq!(arc.len(), DEFAULT_ARC_SEGMENTS as usize + 1);
    assert!(dist(arc[0], expected.t1) <= 1e-12);
    assert!(dist(arc[DEFAULT_ARC_SEGMENTS as usize], expected.t2) <= 1e-12);
    assert!(dist(arc[DEFAULT_ARC_SEGMENTS as usize / 2], expected.mid) <= 1e-12);

    // Every single arc sample lies at exact radius 2.0 from exact centre.
    for pt in arc {
        assert!(
            (dist(*pt, expected.centre) - 2.0).abs() <= 1e-9,
            "sample {pt:?} deviates from centre {:?} R=2.0",
            expected.centre
        );
    }

    // Recover centre/radius independently from preview arc endpoints & midpoint.
    let recovered = arc_center_and_radius(
        arc[0],
        arc[DEFAULT_ARC_SEGMENTS as usize / 2],
        arc[DEFAULT_ARC_SEGMENTS as usize],
    )
    .expect("recovered arc frame");
    assert!(dist(recovered.center, expected.centre) <= 1e-9);
    assert!((recovered.radius - 2.0).abs() <= 1e-9);

    // Trimmed curve rows match expected trimmed endpoints.
    assert_eq!(rows[1], vec![expected.far_a, expected.t1]);
    assert_eq!(rows[2], vec![expected.far_b, expected.t2]);

    // Trim=No returns arc only.
    let untrimmed = fillet_lines_preview_packet(
        a0,
        a1,
        b0,
        b1,
        true,
        base,
        cursor,
        1.0,
        false,
        DEFAULT_ARC_SEGMENTS,
    )
    .expect("untrimmed preview packet");
    assert_eq!(untrimmed.row_count(), 1);
    assert_eq!(untrimmed.rows()[0], rows[0]);

    // Typed radius without base_point yields identical preview.
    let typed = fillet_lines_preview_packet(
        a0,
        a1,
        b0,
        b1,
        true,
        None,
        Some([9.0, 9.0, 0.0]),
        2.0,
        true,
        DEFAULT_ARC_SEGMENTS,
    )
    .expect("typed preview packet");
    assert_eq!(typed, pkt);

    // Dynamic=No yields empty preview.
    let off = fillet_lines_preview_packet(
        a0,
        a1,
        b0,
        b1,
        false,
        base,
        cursor,
        2.0,
        true,
        DEFAULT_ARC_SEGMENTS,
    )
    .expect("dynamic=no preview packet");
    assert!(off.is_empty());
}

#[test]
fn tilted_3d_arc_and_primitive_preview_match_exact_centre_and_radius() {
    let a0 = [0.0, 0.0, 2.0];
    let a1 = [6.0, 0.0, 2.0];
    let b0 = [0.0, 0.0, 2.0];
    let b1 = [0.0, 6.0, 8.0]; // 45 deg in XZ-ish plane (0,1,1)
    let sol = curve_fillet::fillet_lines(a0, a1, b0, b1, 1.5).expect("3D plane fillet");
    let (frame, samples) = sample_fillet_arc(sol.t1, sol.mid, sol.t2, 32).expect("3D arc sample");
    assert!(dist(frame.center, sol.centre) <= 1e-9);
    assert!((frame.radius - 1.5).abs() <= 1e-9);
    for p in &samples {
        assert!((dist(*p, sol.centre) - 1.5).abs() <= 1e-9);
    }

    // Primitive line/circle fillet preview.
    let xy = Plane3 {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    let circle = Primitive3::Circle {
        center: [0.0, 0.0, 0.0],
        radius: 5.0,
        plane: xy,
    };
    let line = Primitive3::Line {
        p0: [0.0, 6.0, 0.0],
        p1: [10.0, 6.0, 0.0],
    };
    let prim_pkt = fillet_primitives_preview_packet(
        circle,
        line,
        true,
        Some([0.0, 0.0, 0.0]),
        Some([1.0, 0.0, 0.0]),
        0.5,
        1e-7,
        64,
    )
    .expect("line/circle dynamic preview");
    let prim_rows = prim_pkt.rows();
    assert_eq!(prim_rows.len(), 1);
    let expected_c = [11.0_f64.sqrt(), 5.0, 0.0];
    for p in &prim_rows[0] {
        assert!((dist(*p, expected_c) - 1.0).abs() <= 1e-9);
    }
}

#[test]
fn c_abi_two_pass_transactional_safety_and_error_contracts() {
    // 1. Dynamic radius C ABI.
    let base = [1.0, 2.0, 0.0];
    let cur = [4.0, 6.0, 0.0];
    let mut has_r = 99u8;
    let mut out_r = -1.0f64;
    let rc = unsafe {
        narwhal_pure_core_fillet_dynamic_radius_v1(
            1,
            1,
            base.as_ptr(),
            1,
            cur.as_ptr(),
            2.0,
            &mut has_r,
            &mut out_r,
        )
    };
    assert_eq!(rc, ERR_OK);
    assert_eq!(has_r, 1);
    assert!((out_r - 5.0).abs() <= 1e-12);

    // Dynamic=No clears has_radius_out.
    let rc_off = unsafe {
        narwhal_pure_core_fillet_dynamic_radius_v1(
            0,
            1,
            base.as_ptr(),
            1,
            cur.as_ptr(),
            2.0,
            &mut has_r,
            &mut out_r,
        )
    };
    assert_eq!(rc_off, ERR_OK);
    assert_eq!(has_r, 0);

    // 2. Arc preview C ABI: two-pass ERR_SIZE -> ERR_OK with MaybeUninit outputs.
    let arc_pts = [
        2.0,
        0.0,
        0.0,
        2.0 - std::f64::consts::SQRT_2,
        2.0 - std::f64::consts::SQRT_2,
        0.0,
        0.0,
        2.0,
        0.0,
    ];
    let trim_coords = [10.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 10.0, 0.0, 0.0, 2.0, 0.0];
    let trim_offs = [0usize, 2, 4];

    let mut meta = MaybeUninit::<FilletPreviewMetadata>::uninit();
    let rc_size = unsafe {
        narwhal_pure_core_preview_fillet_arc_v1(
            1,
            arc_pts.as_ptr(),
            trim_coords.as_ptr(),
            trim_coords.len(),
            trim_offs.as_ptr(),
            trim_offs.len(),
            16,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            meta.as_mut_ptr(),
        )
    };
    assert_eq!(rc_size, ERR_SIZE);
    let m = unsafe { meta.assume_init() };
    assert_eq!(m.row_count, 3);
    assert_eq!(m.row_offsets_len, 4);
    assert_eq!(m.position_values, (17 + 2 + 2) * 3);

    let mut pos_buf = vec![MaybeUninit::<f64>::uninit(); m.position_values];
    let mut off_buf = vec![MaybeUninit::<usize>::uninit(); m.row_offsets_len];
    let mut meta2 = FilletPreviewMetadata::default();
    let rc_fill = unsafe {
        narwhal_pure_core_preview_fillet_arc_v1(
            1,
            arc_pts.as_ptr(),
            trim_coords.as_ptr(),
            trim_coords.len(),
            trim_offs.as_ptr(),
            trim_offs.len(),
            16,
            pos_buf.as_mut_ptr().cast::<f64>(),
            pos_buf.len(),
            off_buf.as_mut_ptr().cast::<usize>(),
            off_buf.len(),
            &mut meta2,
        )
    };
    assert_eq!(rc_fill, ERR_OK);
    assert_eq!(meta2, m);

    let pos: Vec<f64> = pos_buf
        .into_iter()
        .map(|v| unsafe { v.assume_init() })
        .collect();
    let offs: Vec<usize> = off_buf
        .into_iter()
        .map(|v| unsafe { v.assume_init() })
        .collect();
    assert_eq!(offs, vec![0, 17, 19, 21]);
    for c in pos[..17 * 3].chunks_exact(3) {
        assert!((dist([c[0], c[1], c[2]], [2.0, 2.0, 0.0]) - 2.0).abs() <= 1e-9);
    }

    // Dynamic=No via C ABI yields ERR_OK with 0 rows and touches nothing in buffers.
    let mut sentinel_pos = [777.0f64; 4];
    let mut sentinel_off = [888usize; 2];
    let mut meta_off = FilletPreviewMetadata {
        position_values: 99,
        row_count: 99,
        row_offsets_len: 99,
    };
    let rc_dyn_off = unsafe {
        narwhal_pure_core_preview_fillet_arc_v1(
            0,
            arc_pts.as_ptr(),
            trim_coords.as_ptr(),
            trim_coords.len(),
            trim_offs.as_ptr(),
            trim_offs.len(),
            16,
            sentinel_pos.as_mut_ptr(),
            sentinel_pos.len(),
            sentinel_off.as_mut_ptr(),
            sentinel_off.len(),
            &mut meta_off,
        )
    };
    assert_eq!(rc_dyn_off, ERR_OK);
    assert_eq!(meta_off, FilletPreviewMetadata::default());
    assert_eq!(sentinel_pos, [777.0; 4]);
    assert_eq!(sentinel_off, [888; 2]);

    // 3. Aliasing / null / invalid input checks never write to outputs.
    let line_a = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0];
    let line_b = [0.0, 0.0, 0.0, 0.0, 10.0, 0.0];
    let mut overlap_pos = [123.0f64; 128];
    let mut overlap_off = [456usize; 8];
    let mut overlap_meta = FilletPreviewMetadata::default();
    let rc_null = unsafe {
        narwhal_pure_core_preview_fillet_lines_v1(
            line_a.as_ptr(),
            line_b.as_ptr(),
            1,
            0,
            ptr::null(),
            0,
            ptr::null(),
            1.0,
            1,
            16,
            overlap_pos.as_mut_ptr(),
            overlap_pos.len(),
            overlap_off.as_mut_ptr(),
            overlap_off.len(),
            ptr::null_mut(),
        )
    };
    assert_eq!(rc_null, ERR_NULL);

    // Overlapping metadata inside positions buffer is refused with ERR_NULL.
    let rc_alias = unsafe {
        narwhal_pure_core_preview_fillet_lines_v1(
            line_a.as_ptr(),
            line_b.as_ptr(),
            1,
            0,
            ptr::null(),
            0,
            ptr::null(),
            1.0,
            1,
            16,
            overlap_pos.as_mut_ptr(),
            overlap_pos.len(),
            overlap_off.as_mut_ptr(),
            overlap_off.len(),
            overlap_pos.as_mut_ptr().cast::<FilletPreviewMetadata>(),
        )
    };
    assert_eq!(rc_alias, ERR_NULL);
    assert_eq!(overlap_pos[0], 123.0);

    // Degenerate arc points refused with ERR_INPUT without touching metadata.
    let bad_arc = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0];
    let mut untouched_meta = FilletPreviewMetadata {
        position_values: 5,
        row_count: 6,
        row_offsets_len: 7,
    };
    let rc_bad = unsafe {
        narwhal_pure_core_preview_fillet_arc_v1(
            1,
            bad_arc.as_ptr(),
            ptr::null(),
            0,
            ptr::null(),
            0,
            16,
            overlap_pos.as_mut_ptr(),
            overlap_pos.len(),
            overlap_off.as_mut_ptr(),
            overlap_off.len(),
            &mut untouched_meta,
        )
    };
    assert_eq!(rc_bad, ERR_INPUT);
    assert_eq!(untouched_meta.position_values, 5);
    let _ = (fillet_arc_preview_packet, &mut overlap_meta);
}
