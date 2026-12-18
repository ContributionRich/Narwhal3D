//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Independent golden and property tests for `native/pure_core/src/dim_aligned.rs`.
//!
//! All expected distances and dimension-line placements are derived from closed-form
//! analytic plane-projection formulas rather than captured from the producer.

use narwhal_pure_core::dim_aligned::{
    build_dimension_record, compute_aligned_dimension, compute_offset_aligned_dimension,
    format_dimension_text, narwhal_pure_core_dim_aligned_abi_version,
    narwhal_pure_core_dim_aligned_compute_v1, narwhal_pure_core_dim_aligned_format_v1,
    AnnotationStyle, AnnotationStyleTable, CPlaneFrame, DimAlignedError, ERR_ABI, ERR_COINCIDENT,
    ERR_DEGENERATE_FRAME, ERR_FORMAT, ERR_NON_FINITE, ERR_SHORT_BUFFER, OK,
};
use narwhal_pure_core::unitformat::DisplayMode;
use std::mem::MaybeUninit;

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[test]
fn three_four_five_exact_and_parallel_dimension_line() {
    let p1 = [0.0, 0.0, 0.0];
    let p2 = [3.0, 4.0, 0.0];
    let loc = [0.0, 5.0, 0.0];
    let geom = compute_aligned_dimension(CPlaneFrame::WORLD_TOP, p1, p2, loc).unwrap();
    assert!((geom.measurement - 5.0).abs() <= 1e-12);

    // Dimension line vector must be parallel to (3, 4, 0) and have exact length 5.0.
    let seg = [
        geom.dim_line_end[0] - geom.dim_line_start[0],
        geom.dim_line_end[1] - geom.dim_line_start[1],
        geom.dim_line_end[2] - geom.dim_line_start[2],
    ];
    let len = dist3(geom.dim_line_start, geom.dim_line_end);
    assert!((len - 5.0).abs() <= 1e-12);
    let cross_z = seg[0] * 4.0 - seg[1] * 3.0;
    assert!(cross_z.abs() <= 1e-12, "dim line not parallel: {seg:?}");

    // Location point lies on the infinite dimension line.
    let to_loc = [
        loc[0] - geom.dim_line_start[0],
        loc[1] - geom.dim_line_start[1],
    ];
    let area = seg[0] * to_loc[1] - seg[1] * to_loc[0];
    assert!(area.abs() <= 1e-12);
}

#[test]
fn off_cplane_point_z_seven_projects_before_measuring() {
    let p1 = [0.0, 0.0, 0.0];
    let p2 = [3.0, 4.0, 7.0];
    let loc = [0.0, 5.0, -4.0];
    let geom = compute_aligned_dimension(CPlaneFrame::WORLD_TOP, p1, p2, loc).unwrap();
    assert!(
        (geom.measurement - 5.0).abs() <= 1e-12,
        "expected CPlane-projected 5.0, got {}",
        geom.measurement
    );
    assert_eq!(geom.ext1_origin, [0.0, 0.0, 0.0]);
    assert_eq!(geom.ext2_origin, [3.0, 4.0, 0.0]);
    assert_eq!(geom.dim_line_start[2], 0.0);
    assert_eq!(geom.dim_line_end[2], 0.0);
    assert_eq!(geom.text_position[2], 0.0);
}

#[test]
fn tilted_shifted_cplane_projects_points_to_exact_closed_form() {
    // 3-4-5 rotated basis in XZ plane, origin shifted to (10, -20, 30).
    let frame = CPlaneFrame {
        origin: [10.0, -20.0, 30.0],
        x_axis: [0.6, 0.0, 0.8],
        y_axis: [0.0, 1.0, 0.0],
        z_axis: [-0.8, 0.0, 0.6],
    };
    // Construct p1 at (u=1, v=2, w=7) and p2 at (u=6, v=14, w=-3).
    // Closed-form CPlane distance = hypot(5, 12) = 13.0 exactly.
    let to_world = |u: f64, v: f64, w: f64| {
        [
            frame.origin[0] + frame.x_axis[0] * u + frame.y_axis[0] * v + frame.z_axis[0] * w,
            frame.origin[1] + frame.x_axis[1] * u + frame.y_axis[1] * v + frame.z_axis[1] * w,
            frame.origin[2] + frame.x_axis[2] * u + frame.y_axis[2] * v + frame.z_axis[2] * w,
        ]
    };
    let p1 = to_world(1.0, 2.0, 7.0);
    let p2 = to_world(6.0, 14.0, -3.0);
    let loc = to_world(3.0, 8.0, 5.0);
    let geom = compute_aligned_dimension(frame, p1, p2, loc).unwrap();
    assert!((geom.measurement - 13.0).abs() <= 1e-12);
    // Both extension origins and dim line lie on the CPlane (dot(pt - origin, z_axis) == 0).
    for pt in [
        geom.ext1_origin,
        geom.ext2_origin,
        geom.dim_line_start,
        geom.dim_line_end,
        geom.text_position,
    ] {
        let d = [
            pt[0] - frame.origin[0],
            pt[1] - frame.origin[1],
            pt[2] - frame.origin[2],
        ];
        assert!(dot3(d, frame.z_axis).abs() <= 1e-12);
    }
}

#[test]
fn continue_and_baseline_geometry_measurements_match_closed_form() {
    let p0 = [0.0, 0.0, 0.0];
    let p1 = [10.0, 0.0, 0.0];
    let p2 = [25.0, 0.0, 0.0];
    let loc = [5.0, 4.0, 0.0];
    let style = AnnotationStyle::default();

    let d1 = compute_aligned_dimension(CPlaneFrame::WORLD_TOP, p0, p1, loc).unwrap();
    assert!((d1.measurement - 10.0).abs() <= 1e-12);
    assert!((d1.signed_offset - 4.0).abs() <= 1e-12);

    // Continue: chain from d1's second point passing through d1's dim line.
    let d_cont =
        compute_aligned_dimension(CPlaneFrame::WORLD_TOP, p1, p2, d1.dim_line_end).unwrap();
    assert!((d_cont.measurement - 15.0).abs() <= 1e-12);
    assert!((d_cont.signed_offset - 4.0).abs() <= 1e-12);
    assert_eq!(d_cont.dim_line_start, d1.dim_line_end);

    // Baseline: restart from p0 to p2, stepped outward by baseline_spacing.
    let next_offset = d1.signed_offset + style.baseline_spacing;
    let d_base =
        compute_offset_aligned_dimension(CPlaneFrame::WORLD_TOP, p0, p2, next_offset).unwrap();
    assert!((d_base.measurement - 25.0).abs() <= 1e-12);
    assert!((d_base.signed_offset - 7.0).abs() <= 1e-12);
    assert_eq!(d_base.dim_line_start, [0.0, 7.0, 0.0]);
    assert_eq!(d_base.dim_line_end, [25.0, 7.0, 0.0]);
}

#[test]
fn unrounded_measurement_preserved_and_rounded_only_at_format_time() {
    let geom = compute_aligned_dimension(
        CPlaneFrame::WORLD_TOP,
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 2.0, 0.0],
    )
    .unwrap();
    let expected = std::f64::consts::SQRT_2;
    assert!((geom.measurement - expected).abs() / expected <= 1e-12);

    let dec2 = AnnotationStyle {
        display_mode: DisplayMode::Decimal,
        precision: 2,
        ..AnnotationStyle::default()
    };
    let dec4 = AnnotationStyle {
        display_mode: DisplayMode::Decimal,
        precision: 4,
        suffix: " mm".to_owned(),
        ..AnnotationStyle::default()
    };
    let frac16 = AnnotationStyle {
        display_mode: DisplayMode::Fractional,
        precision: 16,
        ..AnnotationStyle::default()
    };

    let r2 = build_dimension_record(geom, &dec2, None).unwrap();
    let r4 = build_dimension_record(geom, &dec4, None).unwrap();
    let rf = build_dimension_record(geom, &frac16, None).unwrap();

    assert_eq!(r2.formatted_text, "1.41");
    assert_eq!(r4.formatted_text, "1.4142 mm");
    assert_eq!(rf.formatted_text, "1-7/16");
    // Exact unrounded measurement is untouched across all formats.
    assert_eq!(r2.geometry.measurement, geom.measurement);
    assert_eq!(r4.geometry.measurement, geom.measurement);
    assert_eq!(rf.geometry.measurement, geom.measurement);

    // Override replaces formatted text without altering measurement.
    let ovr = build_dimension_record(geom, &dec2, Some("TYP.")).unwrap();
    assert_eq!(ovr.formatted_text, "TYP.");
    assert_eq!(ovr.geometry.measurement, geom.measurement);
}

#[test]
fn annotation_style_table_validation_and_lookup() {
    let mut table = AnnotationStyleTable::default();
    assert_eq!(table.current_name(), "Default");

    let arch = AnnotationStyle {
        name: "Arch".to_owned(),
        display_mode: DisplayMode::FeetInch,
        precision: 16,
        baseline_spacing: 6.0,
        ..AnnotationStyle::default()
    };
    table.insert(arch.clone()).unwrap();
    assert_eq!(
        table.insert(arch.clone()),
        Err(DimAlignedError::DuplicateStyle("Arch".to_owned()))
    );
    assert_eq!(table.set_current("arch").unwrap().name, "Arch");
    assert_eq!(
        format_dimension_text(30.5, table.current().unwrap(), None).unwrap(),
        "2'-6 1/2\""
    );

    let bad_style = AnnotationStyle {
        name: "Bad".to_owned(),
        display_mode: DisplayMode::Decimal,
        precision: 13,
        ..AnnotationStyle::default()
    };
    assert!(matches!(
        table.insert(bad_style),
        Err(DimAlignedError::FormatError(_))
    ));
}

#[test]
fn refusals_reject_coincident_nonfinite_and_invalid_frames() {
    // Points separated only along Z on XY CPlane project to coincident points -> refused.
    assert_eq!(
        compute_aligned_dimension(
            CPlaneFrame::WORLD_TOP,
            [1.0, 2.0, 0.0],
            [1.0, 2.0, 9.0],
            [0.0, 0.0, 0.0],
        ),
        Err(DimAlignedError::CoincidentPoints)
    );
    assert_eq!(
        compute_aligned_dimension(
            CPlaneFrame::WORLD_TOP,
            [f64::NAN, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        ),
        Err(DimAlignedError::NonFinite)
    );
    let non_ortho = CPlaneFrame {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.5, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    assert_eq!(
        compute_aligned_dimension(non_ortho, [0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        Err(DimAlignedError::NonOrthogonalFrame)
    );
}

#[test]
fn c_abi_compute_and_format_respect_sentinels_and_refusals() {
    assert_eq!(narwhal_pure_core_dim_aligned_abi_version(), 1);
    let frame9 = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let p1 = [0.0, 0.0, 0.0];
    let p2 = [3.0, 4.0, 7.0];
    let loc = [0.0, 5.0, 0.0];

    let mut meas = MaybeUninit::new(999.0_f64);
    let mut line6 = [MaybeUninit::new(999.0_f64); 6];
    let mut text3 = [MaybeUninit::new(999.0_f64); 3];

    // Overlapping output pointers refused without touching outputs.
    let rc_overlap = unsafe {
        narwhal_pure_core_dim_aligned_compute_v1(
            frame9.as_ptr(),
            p1.as_ptr(),
            p2.as_ptr(),
            loc.as_ptr(),
            line6.as_mut_ptr().cast::<f64>(),
            line6.as_mut_ptr().cast::<f64>(),
            text3.as_mut_ptr().cast::<f64>(),
        )
    };
    assert_eq!(rc_overlap, ERR_ABI);
    assert_eq!(unsafe { line6[0].assume_init() }, 999.0);

    // Coincident projected points refused without touching outputs.
    let rc_coinc = unsafe {
        narwhal_pure_core_dim_aligned_compute_v1(
            frame9.as_ptr(),
            p1.as_ptr(),
            [0.0, 0.0, 7.0].as_ptr(),
            loc.as_ptr(),
            meas.as_mut_ptr(),
            line6.as_mut_ptr().cast::<f64>(),
            text3.as_mut_ptr().cast::<f64>(),
        )
    };
    assert_eq!(rc_coinc, ERR_COINCIDENT);
    assert_eq!(unsafe { meas.assume_init() }, 999.0);

    // Degenerate frame refused.
    let bad_frame = [0.0; 9];
    assert_eq!(
        unsafe {
            narwhal_pure_core_dim_aligned_compute_v1(
                bad_frame.as_ptr(),
                p1.as_ptr(),
                p2.as_ptr(),
                loc.as_ptr(),
                meas.as_mut_ptr(),
                line6.as_mut_ptr().cast::<f64>(),
                text3.as_mut_ptr().cast::<f64>(),
            )
        },
        ERR_DEGENERATE_FRAME
    );

    // Non-finite point refused.
    assert_eq!(
        unsafe {
            narwhal_pure_core_dim_aligned_compute_v1(
                frame9.as_ptr(),
                [f64::NAN, 0.0, 0.0].as_ptr(),
                p2.as_ptr(),
                loc.as_ptr(),
                meas.as_mut_ptr(),
                line6.as_mut_ptr().cast::<f64>(),
                text3.as_mut_ptr().cast::<f64>(),
            )
        },
        ERR_NON_FINITE
    );

    // Valid compute.
    assert_eq!(
        unsafe {
            narwhal_pure_core_dim_aligned_compute_v1(
                frame9.as_ptr(),
                p1.as_ptr(),
                p2.as_ptr(),
                loc.as_ptr(),
                meas.as_mut_ptr(),
                line6.as_mut_ptr().cast::<f64>(),
                text3.as_mut_ptr().cast::<f64>(),
            )
        },
        OK
    );
    assert!((unsafe { meas.assume_init() } - 5.0).abs() <= 1e-12);

    // Format two-pass query.
    let mut needed = 0usize;
    assert_eq!(
        unsafe {
            narwhal_pure_core_dim_aligned_format_v1(5.0, 0, 2, std::ptr::null_mut(), 0, &mut needed)
        },
        ERR_SHORT_BUFFER
    );
    assert_eq!(needed, 4);
    let mut buf = vec![0u8; needed];
    let mut written = 0usize;
    assert_eq!(
        unsafe {
            narwhal_pure_core_dim_aligned_format_v1(
                5.0,
                0,
                2,
                buf.as_mut_ptr(),
                buf.len(),
                &mut written,
            )
        },
        OK
    );
    assert_eq!(&buf[..written], b"5.00");

    // Format invalid precision refused.
    assert_eq!(
        unsafe {
            narwhal_pure_core_dim_aligned_format_v1(
                5.0,
                0,
                13,
                buf.as_mut_ptr(),
                buf.len(),
                &mut written,
            )
        },
        ERR_FORMAT
    );

    // Null input pointer returns ERR_ABI, not ERR_NON_FINITE.
    assert_eq!(
        unsafe {
            narwhal_pure_core_dim_aligned_compute_v1(
                frame9.as_ptr(),
                std::ptr::null(),
                p2.as_ptr(),
                loc.as_ptr(),
                meas.as_mut_ptr(),
                line6.as_mut_ptr().cast::<f64>(),
                text3.as_mut_ptr().cast::<f64>(),
            )
        },
        ERR_ABI
    );

    // Large-magnitude (1e80) perpendicular axes normalize before cross product without overflow.
    let big_frame = [0.0, 0.0, 0.0, 1e80, 0.0, 0.0, 0.0, 1e80, 0.0];
    assert_eq!(
        unsafe {
            narwhal_pure_core_dim_aligned_compute_v1(
                big_frame.as_ptr(),
                p1.as_ptr(),
                p2.as_ptr(),
                loc.as_ptr(),
                meas.as_mut_ptr(),
                line6.as_mut_ptr().cast::<f64>(),
                text3.as_mut_ptr().cast::<f64>(),
            )
        },
        OK
    );
    assert!((unsafe { meas.assume_init() } - 5.0).abs() <= 1e-12);
}

#[test]
fn large_midpoint_skewed_basis_and_style_whitespace_edge_cases() {
    // 1. Midpoint at extreme finite coordinate [0, 1e308, 0]..[1, 1e308, 0] does not overflow.
    let geom = compute_aligned_dimension(
        CPlaneFrame::WORLD_TOP,
        [0.0, 1e308, 0.0],
        [1.0, 1e308, 0.0],
        [0.5, 1e308, 0.0],
    )
    .unwrap();
    assert!((geom.measurement - 1.0).abs() <= 1e-12);
    assert_eq!(geom.text_position, [0.5, 1e308, 0.0]);

    // 2. Slightly skewed axes within ORTHO_TOLERANCE are orthogonalized before projection.
    let skewed = CPlaneFrame {
        origin: [0.0; 3],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [5e-7, 1.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    let (uv, proj) = skewed.project_point([0.0, 1.0, 5.0]).unwrap();
    assert!(uv[0].abs() <= 1e-12, "skewed X leak: {}", uv[0]);
    assert!((uv[1] - 1.0).abs() <= 1e-12);
    assert!(proj[0].abs() <= 1e-12);

    // 3. Style names with surrounding whitespace are rejected consistently.
    let spaced = AnnotationStyle {
        name: " Arch ".to_owned(),
        ..AnnotationStyle::default()
    };
    assert!(matches!(
        spaced.validate(),
        Err(DimAlignedError::InvalidStyle(_))
    ));
}
