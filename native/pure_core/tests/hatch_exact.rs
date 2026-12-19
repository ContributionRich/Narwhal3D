//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact geometric and acceptance tests for `narwhal_pure_core::hatch` (#962).

use narwhal_pure_core::hatch::{
    extract_boundary_regions, hatch_curves, hatch_from_boundary_curves, hatch_from_closed_curves,
    ExactCurve3d, ExactLine3d, ExactNurbs3d, ExactSegment3d, GradientFill, GradientKind,
    GradientStop, HatchError, HatchFillKind, HatchLineDefinition, HatchObject, HatchOptions,
    HatchPattern, HatchPatternTable, PlaneFrame,
};
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::PI;

fn rational_circle_nurbs(plane: PlaneFrame, radius: f64) -> ExactCurve3d {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let ring = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, w),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, w),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, w),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, w),
        (1.0, 0.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 4);
    for &(lx, ly, wt) in &ring {
        let p = plane.unproject([lx * radius, ly * radius]);
        cvs.extend_from_slice(&[p[0] * wt, p[1] * wt, p[2] * wt, wt]);
    }
    ExactCurve3d::Nurbs(ExactNurbs3d {
        order: 3,
        rational: true,
        knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
        cvs,
    })
}

#[test]
fn square_with_circular_hole_exact_area_and_exact_loops() {
    let table = HatchPatternTable::new_with_defaults();
    let opts = HatchOptions::default();
    let r = 2.5_f64;
    let square = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [-5.0, -5.0], [5.0, 5.0]);
    let hole = ExactCurve3d::circle(PlaneFrame::WORLD_XY, r);

    let hatches = hatch_from_closed_curves(&[square.clone(), hole.clone()], &opts, &table)
        .expect("square with circular hole must hatch");
    assert_eq!(hatches.len(), 1);
    let hatch = &hatches[0];
    assert_eq!(hatch.regions.len(), 1);
    assert_eq!(hatch.regions[0].holes.len(), 1);

    // Boundary loops are exact copies of the input curves (no tessellation).
    assert_eq!(hatch.regions[0].outer.curve, square);
    assert_eq!(hatch.regions[0].holes[0].curve, hole);
    assert!(matches!(
        hatch.regions[0].holes[0].curve,
        ExactCurve3d::Circle(_)
    ));

    let expected = 100.0 - PI * r * r;
    let area = hatch.exact_area().expect("exact area");
    assert!(
        (area - expected).abs() < 1e-10,
        "expected {expected}, got {area}"
    );
}

#[test]
fn tilted_3d_plane_square_with_nurbs_circular_hole_exact_area() {
    let table = HatchPatternTable::new_with_defaults();
    let opts = HatchOptions::default();
    let tilted =
        PlaneFrame::from_origin_normal([1.0, -2.0, 3.0], [1.0, 1.0, 1.0]).expect("tilted plane");
    let r = 2.0_f64;
    let square = ExactCurve3d::rectangle(tilted, [-5.0, -5.0], [5.0, 5.0]);
    let nurbs_hole = rational_circle_nurbs(tilted, r);

    let hatches = hatch_from_closed_curves(&[square, nurbs_hole], &opts, &table)
        .expect("tilted square with NURBS hole must hatch");
    assert_eq!(hatches.len(), 1);
    let area = hatches[0].exact_area().expect("exact area");
    let expected = 100.0 - PI * r * r;
    assert!(
        (area - expected).abs() < 1e-10,
        "expected {expected}, got {area}"
    );
}

#[test]
fn three_level_nesting_parity_and_combine_regions() {
    let table = HatchPatternTable::new_with_defaults();
    let outer = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [-10.0, -10.0], [10.0, 10.0]);
    let hole = ExactCurve3d::circle(PlaneFrame::WORLD_XY, 5.0);
    let island = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [-1.0, -1.0], [1.0, 1.0]);

    let separate = hatch_from_closed_curves(
        &[outer.clone(), hole.clone(), island.clone()],
        &HatchOptions {
            combine_regions: false,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("separate nested regions");
    assert_eq!(separate.len(), 2);
    let sum_area = separate[0].exact_area().unwrap() + separate[1].exact_area().unwrap();
    let expected = 400.0 - PI * 25.0 + 4.0;
    assert!((sum_area - expected).abs() < 1e-10);

    let combined = hatch_from_closed_curves(
        &[outer, hole, island],
        &HatchOptions {
            combine_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("combined nested regions");
    assert_eq!(combined.len(), 1);
    assert_eq!(combined[0].regions.len(), 2);
    assert!((combined[0].exact_area().unwrap() - expected).abs() < 1e-10);
}

#[test]
fn two_overlapping_circles_boundary_yes_exact_lens_region() {
    let table = HatchPatternTable::new_with_defaults();
    let r = 3.0_f64;
    let d = 2.4_f64;
    let p1 = PlaneFrame::from_origin_normal([-d * 0.5, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
    let p2 = PlaneFrame::from_origin_normal([d * 0.5, 0.0, 0.0], [0.0, 0.0, 1.0]).unwrap();
    let c1 = ExactCurve3d::circle(p1, r);
    let c2 = ExactCurve3d::circle(p2, r);

    let opts = HatchOptions {
        boundary: true,
        all_regions: false,
        ..HatchOptions::default()
    };
    let hatches =
        hatch_from_boundary_curves(&[c1.clone(), c2.clone()], &[[0.0, 0.0, 0.0]], &opts, &table)
            .expect("lens region must extract");
    assert_eq!(hatches.len(), 1);
    let lens = &hatches[0];
    assert_eq!(lens.regions.len(), 1);

    // Must be bounded by exact analytic circular arcs, not polylines.
    match &lens.regions[0].outer.curve {
        ExactCurve3d::PolyCurve(segs) => {
            assert_eq!(segs.len(), 2);
            assert!(segs.iter().all(|s| matches!(s, ExactSegment3d::Arc(_))));
        }
        other => panic!("expected exact PolyCurve of circular arcs, got {other:?}"),
    }

    let expected_lens =
        2.0 * r * r * (d / (2.0 * r)).dacos() - (d * 0.5) * (4.0 * r * r - d * d).sqrt();
    let area = lens.exact_area().expect("lens area");
    assert!(
        (area - expected_lens).abs() < 1e-10,
        "expected {expected_lens}, got {area}"
    );

    // AllRegions=true extracts all 3 atomic regions (left crescent, lens, right crescent).
    let all_opts = HatchOptions {
        boundary: true,
        all_regions: true,
        combine_regions: false,
        ..HatchOptions::default()
    };
    let all = hatch_curves(&[c1, c2], &[], &all_opts, &table).expect("all 3 regions");
    assert_eq!(all.len(), 3);
    let total_union: f64 = all.iter().map(|h| h.exact_area().unwrap()).sum();
    let expected_union = 2.0 * PI * r * r - expected_lens;
    assert!(
        (total_union - expected_union).abs() < 1e-10,
        "expected union {expected_union}, got {total_union}"
    );
}

#[test]
fn boundary_yes_nurbs_circle_split_by_line_preserves_exact_nurbs_arc() {
    let table = HatchPatternTable::new_with_defaults();
    let r = 4.0_f64;
    let nurbs_circle = rational_circle_nurbs(PlaneFrame::WORLD_XY, r);
    let bisector = ExactCurve3d::line([-6.0, 0.0, 0.0], [6.0, 0.0, 0.0]);

    let opts = HatchOptions {
        boundary: true,
        all_regions: false,
        ..HatchOptions::default()
    };
    let hatches =
        hatch_from_boundary_curves(&[nurbs_circle, bisector], &[[0.0, 2.0, 0.0]], &opts, &table)
            .expect("upper semicircle from NURBS + line");
    assert_eq!(hatches.len(), 1);
    let area = hatches[0].exact_area().unwrap();
    let expected = 0.5 * PI * r * r;
    assert!(
        (area - expected).abs() < 1e-10,
        "expected {expected}, got {area}"
    );
    match &hatches[0].regions[0].outer.curve {
        ExactCurve3d::PolyCurve(segs) => {
            assert!(segs.iter().any(|s| matches!(s, ExactSegment3d::Nurbs(_))));
            assert!(segs.iter().any(|s| matches!(s, ExactSegment3d::Line(_))));
        }
        other => panic!("expected PolyCurve with exact NURBS + Line, got {other:?}"),
    }
}

#[test]
fn boundary_yes_extract_candidate_regions_square_with_disjoint_circle() {
    let square = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [-5.0, -5.0], [5.0, 5.0]);
    let circle = ExactCurve3d::circle(PlaneFrame::WORLD_XY, 2.0);
    let (_, regions) = extract_boundary_regions(&[square, circle]).expect("candidate regions");
    assert_eq!(regions.len(), 2);
    let mut areas: Vec<f64> = regions.iter().map(|r| r.exact_area().unwrap()).collect();
    areas.sort_by(f64::total_cmp);
    assert!((areas[0] - PI * 4.0).abs() < 1e-10);
    assert!((areas[1] - (100.0 - PI * 4.0)).abs() < 1e-10);
}

#[test]
fn scaling_hatch_scales_boundary_and_keeps_pattern_scale_invariant() {
    let table = HatchPatternTable::new_with_defaults();
    let opts = HatchOptions {
        pattern_name: "Hatch1".to_owned(),
        fill_kind: HatchFillKind::Pattern,
        pattern_scale: 2.75,
        pattern_rotation: 0.25,
        base_point: [1.0, 1.0, 0.0],
        show_boundary: true,
        ..HatchOptions::default()
    };
    let square = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [0.0, 0.0], [10.0, 10.0]);
    let circle = ExactCurve3d::circle(
        PlaneFrame::from_origin_normal([5.0, 5.0, 0.0], [0.0, 0.0, 1.0]).unwrap(),
        2.0,
    );
    let mut hatch: HatchObject = hatch_from_closed_curves(&[square, circle], &opts, &table)
        .expect("hatch")
        .into_iter()
        .next()
        .unwrap();

    let orig_area = hatch.exact_area().unwrap();
    assert_eq!(hatch.pattern_scale, 2.75);

    // Uniform scale by 3x around origin.
    hatch.scale([0.0, 0.0, 0.0], [3.0, 3.0, 3.0]).unwrap();
    assert_eq!(
        hatch.pattern_scale, 2.75,
        "pattern_scale must remain invariant"
    );
    assert!((hatch.exact_area().unwrap() - 9.0 * orig_area).abs() < 1e-9);
    assert!(matches!(
        hatch.regions[0].holes[0].curve,
        ExactCurve3d::Circle(c) if (c.radius - 6.0).abs() < 1e-12
    ));

    // Non-uniform scale by (2, 0.5, 1) turns circle into exact rational NURBS ellipse.
    let area_before_nonunif = hatch.exact_area().unwrap();
    hatch.scale([0.0, 0.0, 0.0], [2.0, 0.5, 1.0]).unwrap();
    assert_eq!(
        hatch.pattern_scale, 2.75,
        "pattern_scale must remain invariant"
    );
    assert!((hatch.exact_area().unwrap() - area_before_nonunif).abs() < 1e-9);
    assert!(matches!(
        hatch.regions[0].holes[0].curve,
        ExactCurve3d::Nurbs(_)
    ));
}

#[test]
fn pattern_table_gradient_and_display_line_clipping() {
    let mut table = HatchPatternTable::new_with_defaults();
    assert!(table.find_by_name("solid").is_some());
    assert!(table.find_by_name("Hatch1").is_some());
    assert!(table.find_by_name("Dash").is_some());

    let custom = HatchPattern {
        name: "CustomBrick".to_owned(),
        description: "Horizontal + staggered".to_owned(),
        fill_kind: HatchFillKind::Pattern,
        lines: vec![HatchLineDefinition {
            angle_radians: 0.0,
            base_point: [0.0, 0.0],
            offset: [0.0, 2.0],
            dashes: vec![1.0, -0.5],
        }],
    };
    table
        .add_pattern([9u8; 16], custom)
        .expect("add custom pattern");
    assert!(table.find_by_name("CustomBrick").is_some());

    let square = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [-5.0, -5.0], [5.0, 5.0]);
    let hole = ExactCurve3d::circle(PlaneFrame::WORLD_XY, 2.0);
    let opts = HatchOptions {
        pattern_name: "Hatch1".to_owned(),
        fill_kind: HatchFillKind::Pattern,
        pattern_scale: 1.0,
        show_boundary: true,
        ..HatchOptions::default()
    };
    let hatch = &hatch_from_closed_curves(&[square, hole], &opts, &table).unwrap()[0];
    let lines = hatch.generate_pattern_lines(&table).expect("display lines");
    assert!(!lines.is_empty());
    // Every generated display segment midpoint must lie strictly inside outer and outside hole.
    for (a, b) in &lines {
        let mid = [
            0.5 * (a[0] + b[0]),
            0.5 * (a[1] + b[1]),
            0.5 * (a[2] + b[2]),
        ];
        assert!(mid[0] > -5.0 && mid[0] < 5.0 && mid[1] > -5.0 && mid[1] < 5.0);
        assert!(mid[0].dhypot(mid[1]) > 2.0 - 1e-6);
    }

    // Gradient validation works.
    let grad_opts = HatchOptions {
        fill_kind: HatchFillKind::Gradient(GradientFill {
            kind: GradientKind::Linear,
            stops: vec![
                GradientStop {
                    position: 0.0,
                    rgba: [1.0, 0.0, 0.0, 1.0],
                },
                GradientStop {
                    position: 1.0,
                    rgba: [0.0, 0.0, 1.0, 1.0],
                },
            ],
            start_point: [-5.0, 0.0],
            end_point: [5.0, 0.0],
            repeat: 1.0,
        }),
        ..HatchOptions::default()
    };
    grad_opts.validate(&table).expect("valid gradient");
    assert!(table.remove_by_name("CustomBrick"));
}

#[test]
fn invalid_and_degenerate_inputs_return_structured_errors() {
    let table = HatchPatternTable::new_with_defaults();
    let opts = HatchOptions::default();

    // Empty selection.
    assert_eq!(
        hatch_from_closed_curves(&[], &opts, &table),
        Err(HatchError::EmptySelection)
    );

    // Open curve with Boundary=No.
    let open = ExactCurve3d::line([0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
    assert_eq!(
        hatch_from_closed_curves(&[open], &opts, &table),
        Err(HatchError::OpenCurve { index: 0 })
    );

    // Non-planar 3D polyline.
    let non_planar = ExactCurve3d::polyline(vec![
        [0.0, 0.0, 0.0],
        [5.0, 0.0, 0.0],
        [5.0, 5.0, 2.0],
        [0.0, 5.0, 0.0],
        [0.0, 0.0, 0.0],
    ]);
    assert!(matches!(
        hatch_from_closed_curves(&[non_planar], &opts, &table),
        Err(HatchError::NonPlanar { .. })
    ));

    // Non-coplanar pair.
    let sq0 = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [0.0, 0.0], [4.0, 4.0]);
    let p_off = PlaneFrame::from_origin_normal([0.0, 0.0, 1.5], [0.0, 0.0, 1.0]).unwrap();
    let sq1 = ExactCurve3d::rectangle(p_off, [1.0, 1.0], [2.0, 2.0]);
    assert_eq!(
        hatch_from_closed_curves(&[sq0.clone(), sq1], &opts, &table),
        Err(HatchError::NonPlanar { index: 1 })
    );

    // NaN / Inf coordinates.
    let nan_sq = ExactCurve3d::polyline(vec![
        [0.0, 0.0, 0.0],
        [f64::NAN, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
    ]);
    assert!(matches!(
        hatch_from_closed_curves(&[nan_sq], &opts, &table),
        Err(HatchError::NonFinite { .. })
    ));

    // Non-positive or NaN pattern scale.
    for bad_scale in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let bad_opts = HatchOptions {
            pattern_scale: bad_scale,
            ..HatchOptions::default()
        };
        let res = hatch_from_closed_curves(std::slice::from_ref(&sq0), &bad_opts, &table);
        assert!(matches!(
            res,
            Err(HatchError::InvalidPatternScale { .. } | HatchError::NonFinite { .. })
        ));
    }

    // Missing pattern name.
    let missing_pat = HatchOptions {
        pattern_name: "DoesNotExist".to_owned(),
        ..HatchOptions::default()
    };
    assert!(matches!(
        hatch_from_closed_curves(&[sq0], &missing_pat, &table),
        Err(HatchError::PatternNotFound { .. })
    ));
}

#[test]
fn rotated_circle_cut_by_line_and_combine_regions_edge_cancellation() {
    let table = HatchPatternTable::new_with_defaults();
    let rotated_plane = PlaneFrame {
        origin: [0.0, 0.0, 0.0],
        x_axis: [0.0, 1.0, 0.0],
        y_axis: [-1.0, 0.0, 0.0],
        z_axis: [0.0, 0.0, 1.0],
    };
    let circle = ExactCurve3d::circle(rotated_plane, 2.0);
    let cut = ExactCurve3d::line([-3.0, 0.0, 0.0], [3.0, 0.0, 0.0]);
    let all_sep = hatch_from_boundary_curves(
        &[circle.clone(), cut.clone()],
        &[],
        &HatchOptions {
            boundary: true,
            all_regions: true,
            combine_regions: false,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("rotated circle split by line");
    assert_eq!(all_sep.len(), 2);
    assert!((all_sep[0].exact_area().unwrap() - 2.0 * PI).abs() < 1e-10);
    assert!((all_sep[1].exact_area().unwrap() - 2.0 * PI).abs() < 1e-10);

    // CombineRegions=true merges adjacent halves and cancels the shared interior cutter.
    let square = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [0.0, 0.0], [4.0, 4.0]);
    let v_cut = ExactCurve3d::line([2.0, -1.0, 0.0], [2.0, 5.0, 0.0]);
    let merged = hatch_from_boundary_curves(
        &[square, v_cut],
        &[],
        &HatchOptions {
            boundary: true,
            all_regions: true,
            combine_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("merged split square");
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].regions.len(), 1);
    assert!((merged[0].exact_area().unwrap() - 16.0).abs() < 1e-10);
}

#[test]
fn crossing_loops_rejected_and_homogeneous_identity_preserves_radii() {
    let table = HatchPatternTable::new_with_defaults();
    let r1 = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [0.0, 0.0], [4.0, 4.0]);
    let r2 = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [1.0, 1.0], [5.0, 2.0]);
    assert!(matches!(
        hatch_from_closed_curves(&[r1.clone(), r2], &HatchOptions::default(), &table),
        Err(HatchError::CrossingCurves { .. })
    ));

    let hole = ExactCurve3d::circle(
        PlaneFrame::from_origin_normal([2.0, 2.0, 0.0], [0.0, 0.0, 1.0]).unwrap(),
        1.0,
    );
    let mut hatch = hatch_from_closed_curves(&[r1, hole], &HatchOptions::default(), &table)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let orig_area = hatch.exact_area().unwrap();
    // Homogeneous 2*I is the identity transform.
    let two_i = [
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 2.0, 0.0, 0.0],
        [0.0, 0.0, 2.0, 0.0],
        [0.0, 0.0, 0.0, 2.0],
    ];
    hatch.transform(&two_i).unwrap();
    assert!((hatch.exact_area().unwrap() - orig_area).abs() < 1e-10);
}

#[test]
fn longitudinal_offset_near_arc_pick_tiny_nurbs_and_localized_bump() {
    let mut table = HatchPatternTable::new_with_defaults();
    table
        .add_pattern(
            [7u8; 16],
            HatchPattern {
                name: "LongShift".to_owned(),
                description: "Longitudinal shift".to_owned(),
                fill_kind: HatchFillKind::Pattern,
                lines: vec![HatchLineDefinition {
                    angle_radians: 0.0,
                    base_point: [0.0, 0.0],
                    offset: [10.0, 1.0],
                    dashes: Vec::new(),
                }],
            },
        )
        .unwrap();
    let sq = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [0.0, 0.0], [2.0, 2.0]);
    let opts = HatchOptions {
        pattern_name: "LongShift".to_owned(),
        fill_kind: HatchFillKind::Pattern,
        ..HatchOptions::default()
    };
    let h = &hatch_from_closed_curves(&[sq], &opts, &table).unwrap()[0];
    let lines = h.generate_pattern_lines(&table).unwrap();
    assert!(
        !lines.is_empty(),
        "row y=1 with offset [10,1] must hit [0,2]^2"
    );

    // Near-boundary pick inside a full-arc unit circle.
    let unit_arc = ExactCurve3d::arc(PlaneFrame::WORLD_XY, 1.0, 0.0, 2.0 * PI);
    let ang = PI / 64.0;
    let pick = [0.9999 * ang.dcos(), 0.9999 * ang.dsin(), 0.0];
    let picked = hatch_from_boundary_curves(
        &[unit_arc],
        &[pick],
        &HatchOptions {
            boundary: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("near-boundary arc pick must succeed");
    assert!((picked[0].exact_area().unwrap() - PI).abs() < 1e-10);

    // Tiny-knot-domain NURBS circle cut by bisector.
    let ExactCurve3d::Nurbs(mut tiny_nurbs) = rational_circle_nurbs(PlaneFrame::WORLD_XY, 2.0)
    else {
        panic!("expected nurbs");
    };
    for k in &mut tiny_nurbs.knots {
        *k *= 1e-10;
    }
    let bisector = ExactCurve3d::line([-3.0, 0.0, 0.0], [3.0, 0.0, 0.0]);
    let semi = hatch_from_boundary_curves(
        &[ExactCurve3d::Nurbs(tiny_nurbs), bisector],
        &[[0.0, 1.0, 0.0]],
        &HatchOptions {
            boundary: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("tiny knot domain NURBS must split cleanly");
    assert!((semi[0].exact_area().unwrap() - 2.0 * PI).abs() < 1e-10);

    // Non-planar NURBS with a single localized out-of-plane bump in t=0..1/64 must be refused.
    let mut cvs = Vec::new();
    let pts = [
        [0.0, 0.0, 0.0],
        [0.01, 0.0, 1.0],
        [2.0, 0.0, 0.0],
        [2.0, 2.0, 0.0],
        [0.0, 2.0, 0.0],
        [0.0, 0.0, 0.0],
    ];
    for p in pts {
        cvs.extend_from_slice(&[p[0], p[1], p[2], 1.0]);
    }
    let bump = ExactCurve3d::nurbs(2, false, vec![0.0, 0.01, 1.0, 2.0, 3.0, 4.0], cvs);
    assert!(matches!(
        hatch_from_closed_curves(&[bump], &HatchOptions::default(), &table),
        Err(HatchError::NonPlanar { .. })
    ));
}

#[test]
fn self_crossing_bowtie_upside_down_circle_multilobe_nurbs_and_shared_hole_merge() {
    let table = HatchPatternTable::new_with_defaults();

    // 1. Self-crossing closed polyline in Boundary=No is rejected with CrossingCurves.
    let self_crossing = ExactCurve3d::polyline(vec![
        [0.0, 0.0, 0.0],
        [4.0, 4.0, 0.0],
        [0.0, 4.0, 0.0],
        [2.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
    ]);
    assert!(matches!(
        hatch_from_closed_curves(&[self_crossing], &HatchOptions::default(), &table),
        Err(HatchError::CrossingCurves { a: 0, b: 0 })
    ));

    // 2. Inverted-normal circle (+X, -Y, -Z) cut by y=1 retains both upper and lower faces.
    let inverted_plane = PlaneFrame {
        origin: [0.0, 0.0, 0.0],
        x_axis: [1.0, 0.0, 0.0],
        y_axis: [0.0, -1.0, 0.0],
        z_axis: [0.0, 0.0, -1.0],
    };
    let inv_circle = ExactCurve3d::circle(inverted_plane, 2.0);
    let cut_y1 = ExactCurve3d::line([-3.0, 1.0, 0.0], [3.0, 1.0, 0.0]);
    let inv_regions = hatch_from_boundary_curves(
        &[inv_circle, cut_y1],
        &[],
        &HatchOptions {
            boundary: true,
            all_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("inverted circle cut by y=1 must yield 2 regions");
    assert_eq!(inv_regions.len(), 2);
    let total_inv_area: f64 = inv_regions.iter().map(|r| r.exact_area().unwrap()).sum();
    assert!((total_inv_area - 4.0 * PI).abs() < 1e-10);

    // 3. Order-5 curve with endpoints & midpoint on y=0 and two lobes crossing y=0.25 four times.
    let lobe_pts = [
        [0.0, 0.0, 0.0],
        [0.125, 3.0, 0.0],
        [0.25, -4.0, 0.0],
        [0.375, 3.0, 0.0],
        [0.5, 0.0, 0.0],
    ];
    let mut lobe_cvs = Vec::new();
    for p in lobe_pts {
        lobe_cvs.extend_from_slice(&[p[0], p[1], p[2], 1.0]);
    }
    let multilobe = ExactCurve3d::nurbs(
        5,
        false,
        vec![0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
        lobe_cvs,
    );
    let line_y = ExactCurve3d::line([-0.2, 0.25, 0.0], [0.7, 0.25, 0.0]);
    let lobe_hatches = hatch_from_boundary_curves(
        &[multilobe, line_y],
        &[],
        &HatchOptions {
            boundary: true,
            all_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("multi-lobe NURBS cut 4 times must extract bounded lobes");
    assert_eq!(lobe_hatches.len(), 3);

    // 4. High-weight rational quadratic arch closed by its chord -> adaptive GL converges to ~1.0.
    let arch = ExactCurve3d::nurbs(
        3,
        true,
        vec![0.0, 0.0, 1.0, 1.0],
        vec![0.0, 0.0, 0.0, 1.0, 1e8, 1e8, 0.0, 1e8, 2.0, 0.0, 0.0, 1.0],
    );
    let arch_loop = ExactCurve3d::PolyCurve(vec![
        ExactSegment3d::Nurbs(match arch {
            ExactCurve3d::Nurbs(n) => n,
            _ => unreachable!(),
        }),
        ExactSegment3d::Line(ExactLine3d {
            start: [2.0, 0.0, 0.0],
            end: [0.0, 0.0, 0.0],
        }),
    ]);
    let arch_hatch = &hatch_from_closed_curves(&[arch_loop], &HatchOptions::default(), &table)
        .expect("high-weight rational arch must converge")[0];
    assert!(
        (arch_hatch.exact_area().unwrap() - 1.0).abs() < 1e-4,
        "expected area ~1.0, got {}",
        arch_hatch.exact_area().unwrap()
    );

    // 5. Split square with interior standalone circle:
    //    - AllRegions + CombineRegions cancels shared hole boundary -> single region of area 100.
    //    - Without disk selected, hole is preserved -> area 100 - pi * 1^2.
    let sq = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [0.0, 0.0], [10.0, 10.0]);
    let splitter = ExactCurve3d::line([5.0, -1.0, 0.0], [5.0, 11.0, 0.0]);
    let inner_disk = ExactCurve3d::circle(
        PlaneFrame::from_origin_normal([2.5, 5.0, 0.0], [0.0, 0.0, 1.0]).unwrap(),
        1.0,
    );
    let combined_all = hatch_from_boundary_curves(
        &[sq.clone(), splitter.clone(), inner_disk.clone()],
        &[],
        &HatchOptions {
            boundary: true,
            all_regions: true,
            combine_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("all regions merged");
    assert_eq!(combined_all.len(), 1);
    assert_eq!(combined_all[0].regions.len(), 1);
    assert!(combined_all[0].regions[0].holes.is_empty());
    assert!((combined_all[0].exact_area().unwrap() - 100.0).abs() < 1e-10);

    let outer_only = hatch_from_boundary_curves(
        &[sq, splitter, inner_disk],
        &[[1.0, 5.0, 0.0], [7.5, 5.0, 0.0]],
        &HatchOptions {
            boundary: true,
            all_regions: false,
            combine_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("outer faces merged while disk unselected");
    assert_eq!(outer_only.len(), 1);
    assert_eq!(outer_only[0].regions[0].holes.len(), 1);
    assert!((outer_only[0].exact_area().unwrap() - (100.0 - PI)).abs() < 1e-10);
}

#[test]
fn adversarial_r1_reversed_nurbs_curvature_standalone_outer_combine_and_coincident_circles() {
    let table = HatchPatternTable::new_with_defaults();

    // 1. Reversed NURBS half-edge curvature tiebreaker:
    //    Two cubic Bezier arches share exact outgoing tangent (0, +1) when traversed in reverse
    //    from (-1, 0), so minimal cycle separation relies on exact reversed signed curvature.
    //    Area = \int_0^1 3h*t*(1-t)*(12t - 12t^2) dt = 1.2 * h.
    let tight_nurbs = ExactCurve3d::nurbs(
        4,
        false,
        vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        vec![
            1.0, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 1.0, -1.0, 2.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0,
        ],
    );
    let base = ExactCurve3d::line([-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
    let wide_nurbs = ExactCurve3d::nurbs(
        4,
        false,
        vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        vec![
            1.0, 0.0, 0.0, 1.0, 1.0, 4.0, 0.0, 1.0, -1.0, 4.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0,
        ],
    );
    let crescent_faces = hatch_from_boundary_curves(
        &[base, tight_nurbs, wide_nurbs],
        &[],
        &HatchOptions {
            boundary: true,
            all_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("reversed tangent NURBS faces must separate cleanly");
    assert_eq!(crescent_faces.len(), 2);
    let mut areas: Vec<f64> = crescent_faces
        .iter()
        .map(|h| h.exact_area().unwrap())
        .collect();
    areas.sort_by(f64::total_cmp);
    assert!((areas[0] - 2.4).abs() < 1e-10);
    assert!((areas[1] - 2.4).abs() < 1e-10);

    // 2. Standalone outer circle C enclosing split square S (cut by chord x=0):
    //    AllRegions=true + CombineRegions=true must merge into Area(C) with 0 holes.
    let outer_c = ExactCurve3d::circle(PlaneFrame::WORLD_XY, 10.0);
    let inner_sq = ExactCurve3d::rectangle(PlaneFrame::WORLD_XY, [-3.0, -3.0], [3.0, 3.0]);
    let inner_cut = ExactCurve3d::line([0.0, -3.0, 0.0], [0.0, 3.0, 0.0]);
    let merged_all = hatch_from_boundary_curves(
        &[outer_c.clone(), inner_sq.clone(), inner_cut.clone()],
        &[],
        &HatchOptions {
            boundary: true,
            all_regions: true,
            combine_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("standalone outer circle + split inner square combine cleanly");
    assert_eq!(merged_all.len(), 1);
    assert_eq!(merged_all[0].regions.len(), 1);
    assert!(merged_all[0].regions[0].holes.is_empty());
    assert!((merged_all[0].exact_area().unwrap() - PI * 100.0).abs() < 1e-10);

    // Partial selection inside standalone outer circle C: C + S_left selected, S_right unselected.
    let merged_partial = hatch_from_boundary_curves(
        &[outer_c, inner_sq, inner_cut],
        &[[8.0, 0.0, 0.0], [-1.5, 0.0, 0.0]],
        &HatchOptions {
            boundary: true,
            all_regions: false,
            combine_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("partial merge leaves unselected half-square as hole");
    assert_eq!(merged_partial.len(), 1);
    assert_eq!(merged_partial[0].regions.len(), 1);
    assert_eq!(merged_partial[0].regions[0].holes.len(), 1);
    assert!((merged_partial[0].exact_area().unwrap() - (PI * 100.0 - 18.0)).abs() < 1e-10);

    // 3. Coincident circles in Boundary=No (CrossingCurves) and Boundary=Yes (deduplicated).
    let c_dup = ExactCurve3d::circle(PlaneFrame::WORLD_XY, 3.0);
    assert!(matches!(
        hatch_from_closed_curves(
            &[c_dup.clone(), c_dup.clone()],
            &HatchOptions::default(),
            &table
        ),
        Err(HatchError::CrossingCurves { a: 0, b: 1 })
    ));

    let dedup_boundary = hatch_from_boundary_curves(
        &[c_dup.clone(), c_dup],
        &[],
        &HatchOptions {
            boundary: true,
            all_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("coincident circles deduplicate in Boundary=Yes");
    assert_eq!(dedup_boundary.len(), 1);
    assert!((dedup_boundary[0].exact_area().unwrap() - PI * 9.0).abs() < 1e-10);

    let nurbs_c = rational_circle_nurbs(PlaneFrame::WORLD_XY, 2.5);
    let dedup_nurbs = hatch_from_boundary_curves(
        &[nurbs_c.clone(), nurbs_c],
        &[],
        &HatchOptions {
            boundary: true,
            all_regions: true,
            ..HatchOptions::default()
        },
        &table,
    )
    .expect("coincident NURBS circles deduplicate in Boundary=Yes");
    assert_eq!(dedup_nurbs.len(), 1);
    assert!((dedup_nurbs[0].exact_area().unwrap() - PI * 6.25).abs() < 1e-10);
}
