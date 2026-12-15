//! Independent literal controls and C ABI safety tests for `ui_hover_highlight_snapshot` (#826).

use std::mem::size_of;
use std::ptr;

use narwhal_ui_core::ui_hover_highlight_snapshot::{
    hover_snapshot, narwhal_ui_hover_highlight_abi, narwhal_ui_hover_highlight_snapshot,
    HighlightInput, HighlightStyle, HoverRevision, NarwhalHoverPoint2D, NarwhalHoverPointSquare,
    NarwhalHoverProjectedPoint, NarwhalHoverRequest, NarwhalHoverSnapshotMeta, NarwhalHoverSpan,
    NarwhalHoverTargetDesc, PolylineSpan, ProjectedPoint, UiError, FACE_FILL_ALPHA,
    FLAG_GUIDE_PRESENT, FLAG_HAS_CHOICE, MAX_OUTPUT_ITEMS, MAX_POLYLINES, MAX_PROJECTED_POINTS,
    STATUS_ERR_ARG, STATUS_ERR_BOUND, STATUS_ERR_SHORT, STATUS_ERR_STALE, STATUS_OK,
};

const HOVER_STYLE: HighlightStyle = HighlightStyle {
    color: [1.0, 0.55, 0.15, 1.0],
};

const REV_OK: HoverRevision = HoverRevision {
    revision: 1,
    min_valid_revision: 1,
};

fn empty_input() -> HighlightInput<'static> {
    HighlightInput::default()
}

// ---------------------------------------------------------------------------
// Independent Literal Control 1: Polyline validity guard (no bridging)
// ---------------------------------------------------------------------------

#[test]
fn polyline_with_invalid_middle_point_emits_only_valid_neighbor_pair_without_bridging() {
    // Projected polyline [(0,0), invalid(finite placeholder), (2,0), (3,0)]
    // MUST yield ONLY [(2,0), (3,0)] — 1 segment (2 vertices), NEVER bridging (0,0)->(2,0).
    let pts = [
        ProjectedPoint::valid(0.0, 0.0),
        ProjectedPoint::invalid(1.0, 0.0), // finite placeholder for mutation test
        ProjectedPoint::valid(2.0, 0.0),
        ProjectedPoint::valid(3.0, 0.0),
    ];
    let pls = [PolylineSpan { start: 0, len: 4 }];
    let base = HighlightInput {
        point_start: 0,
        point_count: 0,
        polylines: &pls,
        triangle_start: 0,
        triangle_count: 0,
    };

    let snap = hover_snapshot(None, base, &[], false, &pts, HOVER_STYLE, REV_OK).unwrap();
    assert_eq!(
        snap.line_vertices,
        vec![
            NarwhalHoverPoint2D { x: 2.0, y: 0.0 },
            NarwhalHoverPoint2D { x: 3.0, y: 0.0 },
        ]
    );
    assert!(snap.point_squares.is_empty());
    assert!(snap.tri_vertices.is_empty());
}

// ---------------------------------------------------------------------------
// Independent Literal Control 2: Triangle with any invalid corner emits 0 vertices
// ---------------------------------------------------------------------------

#[test]
fn triangle_with_any_invalid_corner_emits_zero_vertices() {
    for invalid_corner in 0..3 {
        let mut pts = [
            ProjectedPoint::valid(10.0, 10.0),
            ProjectedPoint::valid(20.0, 10.0),
            ProjectedPoint::valid(15.0, 25.0),
        ];
        pts[invalid_corner] = ProjectedPoint::invalid(pts[invalid_corner].x, pts[invalid_corner].y);
        let base = HighlightInput {
            point_start: 0,
            point_count: 0,
            polylines: &[],
            triangle_start: 0,
            triangle_count: 1,
        };
        let snap = hover_snapshot(None, base, &[], false, &pts, HOVER_STYLE, REV_OK).unwrap();
        assert!(
            snap.tri_vertices.is_empty(),
            "triangle with invalid corner {invalid_corner} must emit 0 triangle vertices"
        );
    }

    // Complete valid triangle emits exact 3 vertices in order.
    let valid_pts = [
        ProjectedPoint::valid(10.0, 10.0),
        ProjectedPoint::valid(20.0, 10.0),
        ProjectedPoint::valid(15.0, 25.0),
    ];
    let base = HighlightInput {
        point_start: 0,
        point_count: 0,
        polylines: &[],
        triangle_start: 0,
        triangle_count: 1,
    };
    let snap = hover_snapshot(None, base, &[], false, &valid_pts, HOVER_STYLE, REV_OK).unwrap();
    assert_eq!(
        snap.tri_vertices,
        vec![
            NarwhalHoverPoint2D { x: 10.0, y: 10.0 },
            NarwhalHoverPoint2D { x: 20.0, y: 10.0 },
            NarwhalHoverPoint2D { x: 15.0, y: 25.0 },
        ]
    );
}

// ---------------------------------------------------------------------------
// Independent Literal Control 3: Point square bounds & choice precedence over base
// ---------------------------------------------------------------------------

#[test]
fn choice_point_square_bounds_and_choice_overrides_base() {
    // Choice has point (10, 20), polyline [(100, 100), (120, 100)], triangle [(1,1),(2,1),(1,2)].
    // Base has completely distinct geometry that MUST NOT appear when choice is Some.
    let pts = [
        // 0: choice point
        ProjectedPoint::valid(10.0, 20.0),
        // 1..3: choice polyline
        ProjectedPoint::valid(100.0, 100.0),
        ProjectedPoint::valid(120.0, 100.0),
        // 3..6: choice triangle
        ProjectedPoint::valid(1.0, 1.0),
        ProjectedPoint::valid(2.0, 1.0),
        ProjectedPoint::valid(1.0, 2.0),
        // 6: base point (must be ignored when choice is Some)
        ProjectedPoint::valid(999.0, 999.0),
        // 7..9: base polyline (must be ignored when choice is Some)
        ProjectedPoint::valid(500.0, 500.0),
        ProjectedPoint::valid(600.0, 600.0),
        // 9..12: base triangle (must be ignored when choice is Some)
        ProjectedPoint::valid(700.0, 700.0),
        ProjectedPoint::valid(800.0, 700.0),
        ProjectedPoint::valid(750.0, 800.0),
    ];
    let choice_pls = [PolylineSpan { start: 1, len: 2 }];
    let base_pls = [PolylineSpan { start: 7, len: 2 }];

    let choice = HighlightInput {
        point_start: 0,
        point_count: 1,
        polylines: &choice_pls,
        triangle_start: 3,
        triangle_count: 1,
    };
    let base = HighlightInput {
        point_start: 6,
        point_count: 1,
        polylines: &base_pls,
        triangle_start: 9,
        triangle_count: 1,
    };

    // With choice active -> ONLY choice data is used.
    let snap_choice =
        hover_snapshot(Some(choice), base, &[], false, &pts, HOVER_STYLE, REV_OK).unwrap();
    assert_eq!(
        snap_choice.point_squares,
        vec![NarwhalHoverPointSquare {
            x0: 6.0,
            y0: 16.0,
            x1: 14.0,
            y1: 24.0,
        }]
    );
    assert_eq!(
        snap_choice.line_vertices,
        vec![
            NarwhalHoverPoint2D { x: 100.0, y: 100.0 },
            NarwhalHoverPoint2D { x: 120.0, y: 100.0 },
        ]
    );
    assert_eq!(
        snap_choice.tri_vertices,
        vec![
            NarwhalHoverPoint2D { x: 1.0, y: 1.0 },
            NarwhalHoverPoint2D { x: 2.0, y: 1.0 },
            NarwhalHoverPoint2D { x: 1.0, y: 2.0 },
        ]
    );

    // Without active choice (cancelled / None) -> base input is used.
    let snap_base = hover_snapshot(None, base, &[], false, &pts, HOVER_STYLE, REV_OK).unwrap();
    assert_eq!(
        snap_base.point_squares,
        vec![NarwhalHoverPointSquare {
            x0: 995.0,
            y0: 995.0,
            x1: 1003.0,
            y1: 1003.0,
        }]
    );
    assert_eq!(
        snap_base.line_vertices,
        vec![
            NarwhalHoverPoint2D { x: 500.0, y: 500.0 },
            NarwhalHoverPoint2D { x: 600.0, y: 600.0 },
        ]
    );
    assert_eq!(
        snap_base.tri_vertices,
        vec![
            NarwhalHoverPoint2D { x: 700.0, y: 700.0 },
            NarwhalHoverPoint2D { x: 800.0, y: 700.0 },
            NarwhalHoverPoint2D { x: 750.0, y: 800.0 },
        ]
    );
}

// ---------------------------------------------------------------------------
// Independent Literal Control 4: Face fill alpha = 0.35, line alpha = supplied style alpha
// ---------------------------------------------------------------------------

#[test]
fn face_fill_alpha_is_035_and_line_alpha_preserves_supplied_style() {
    let custom_style = HighlightStyle {
        color: [0.2, 0.4, 0.8, 0.72],
    };
    let snap = hover_snapshot(None, empty_input(), &[], false, &[], custom_style, REV_OK).unwrap();
    assert_eq!(snap.point_color, [0.2, 0.4, 0.8, 0.72]);
    assert_eq!(snap.line_color, [0.2, 0.4, 0.8, 0.72]);
    assert_eq!(snap.face_color, [0.2, 0.4, 0.8, FACE_FILL_ALPHA]);
    assert_eq!(snap.face_color[3], 0.35);
}

// ---------------------------------------------------------------------------
// Independent Literal Control 5: Extrusion ghost appended iff guide_present == false
// ---------------------------------------------------------------------------

#[test]
fn ext_ghost_appended_only_when_guide_absent() {
    let pts = [
        ProjectedPoint::valid(0.0, 0.0),
        ProjectedPoint::valid(10.0, 0.0),
        ProjectedPoint::valid(50.0, 50.0),
        ProjectedPoint::valid(60.0, 50.0),
    ];
    let base_pls = [PolylineSpan { start: 0, len: 2 }];
    let ghost_pls = [PolylineSpan { start: 2, len: 2 }];
    let base = HighlightInput {
        point_start: 0,
        point_count: 0,
        polylines: &base_pls,
        triangle_start: 0,
        triangle_count: 0,
    };

    let without_guide =
        hover_snapshot(None, base, &ghost_pls, false, &pts, HOVER_STYLE, REV_OK).unwrap();
    assert_eq!(
        without_guide.line_vertices,
        vec![
            NarwhalHoverPoint2D { x: 0.0, y: 0.0 },
            NarwhalHoverPoint2D { x: 10.0, y: 0.0 },
            NarwhalHoverPoint2D { x: 50.0, y: 50.0 },
            NarwhalHoverPoint2D { x: 60.0, y: 50.0 },
        ]
    );

    let with_guide =
        hover_snapshot(None, base, &ghost_pls, true, &pts, HOVER_STYLE, REV_OK).unwrap();
    assert_eq!(
        with_guide.line_vertices,
        vec![
            NarwhalHoverPoint2D { x: 0.0, y: 0.0 },
            NarwhalHoverPoint2D { x: 10.0, y: 0.0 },
        ]
    );
}

// ---------------------------------------------------------------------------
// Independent Literal Control 6: Empty/cancelled choice, stale revision, physical pixel squares
// ---------------------------------------------------------------------------

#[test]
fn empty_choice_and_stale_revision_and_physical_pixel_squares() {
    // Empty active choice overrides non-empty base -> yields empty snapshot (valid, not error).
    let pts = [
        ProjectedPoint::valid(1.0, 2.0),
        ProjectedPoint::valid(3.0, 4.0),
    ];
    let base_pls = [PolylineSpan { start: 0, len: 2 }];
    let base = HighlightInput {
        point_start: 0,
        point_count: 1,
        polylines: &base_pls,
        triangle_start: 0,
        triangle_count: 0,
    };
    let snap_empty = hover_snapshot(
        Some(empty_input()),
        base,
        &[],
        false,
        &pts,
        HOVER_STYLE,
        REV_OK,
    )
    .unwrap();
    assert!(snap_empty.point_squares.is_empty());
    assert!(snap_empty.line_vertices.is_empty());
    assert!(snap_empty.tri_vertices.is_empty());

    // Stale revision (0 or < min_valid_revision) refused.
    assert_eq!(
        hover_snapshot(
            None,
            empty_input(),
            &[],
            false,
            &[],
            HOVER_STYLE,
            HoverRevision {
                revision: 0,
                min_valid_revision: 0,
            },
        ),
        Err(UiError::StaleRevision)
    );
    assert_eq!(
        hover_snapshot(
            None,
            empty_input(),
            &[],
            false,
            &[],
            HOVER_STYLE,
            HoverRevision {
                revision: 4,
                min_valid_revision: 5,
            },
        ),
        Err(UiError::StaleRevision)
    );

    // Physical pixel squares retain exact 8x8 px size regardless of upstream DPI/zoom coordinate magnitude.
    let dpi_pts = [
        ProjectedPoint::valid(1234.5, 678.25),
        ProjectedPoint::invalid(999.0, 999.0),
        ProjectedPoint::valid(-12.0, 0.0),
    ];
    let choice = HighlightInput {
        point_start: 0,
        point_count: 3,
        polylines: &[],
        triangle_start: 0,
        triangle_count: 0,
    };
    let snap_dpi = hover_snapshot(
        Some(choice),
        empty_input(),
        &[],
        false,
        &dpi_pts,
        HOVER_STYLE,
        HoverRevision {
            revision: 9,
            min_valid_revision: 5,
        },
    )
    .unwrap();
    assert_eq!(snap_dpi.revision, 9);
    assert_eq!(
        snap_dpi.point_squares,
        vec![
            NarwhalHoverPointSquare {
                x0: 1230.5,
                y0: 674.25,
                x1: 1238.5,
                y1: 682.25,
            },
            NarwhalHoverPointSquare {
                x0: -16.0,
                y0: -4.0,
                x1: -8.0,
                y1: 4.0,
            },
        ]
    );
    for sq in &snap_dpi.point_squares {
        assert_eq!(sq.x1 - sq.x0, 8.0);
        assert_eq!(sq.y1 - sq.y0, 8.0);
    }
}

#[test]
fn non_finite_inputs_and_invalid_style_are_rejected() {
    let bad_pt = [ProjectedPoint::valid(f64::NAN, 1.0)];
    let choice = HighlightInput {
        point_start: 0,
        point_count: 1,
        polylines: &[],
        triangle_start: 0,
        triangle_count: 0,
    };
    assert_eq!(
        hover_snapshot(
            Some(choice),
            empty_input(),
            &[],
            false,
            &bad_pt,
            HOVER_STYLE,
            REV_OK
        ),
        Err(UiError::NonFiniteInput)
    );

    // Invalid point with NaN payload is ignored (compatible with selection_core projection).
    let nan_invalid = [ProjectedPoint::invalid(f64::NAN, f64::INFINITY)];
    let snap = hover_snapshot(
        Some(choice),
        empty_input(),
        &[],
        false,
        &nan_invalid,
        HOVER_STYLE,
        REV_OK,
    )
    .unwrap();
    assert!(snap.point_squares.is_empty());

    // Non-finite or out-of-range style color rejected.
    assert_eq!(
        hover_snapshot(
            None,
            empty_input(),
            &[],
            false,
            &[],
            HighlightStyle {
                color: [1.0, f64::INFINITY, 0.0, 1.0],
            },
            REV_OK,
        ),
        Err(UiError::NonFiniteInput)
    );
    assert_eq!(
        hover_snapshot(
            None,
            empty_input(),
            &[],
            false,
            &[],
            HighlightStyle {
                color: [1.0, -0.1, 0.0, 1.0],
            },
            REV_OK,
        ),
        Err(UiError::InvalidStyle)
    );
}

// ---------------------------------------------------------------------------
// C ABI boundary, overlap, sizing, and short-capacity untouched-buffer tests
// ---------------------------------------------------------------------------

#[test]
fn c_abi_roundtrip_and_short_capacity_leaves_zero_partial_writes() {
    assert_eq!(narwhal_ui_hover_highlight_abi(), 1);
    assert_eq!(size_of::<NarwhalHoverProjectedPoint>(), 24);
    assert_eq!(size_of::<NarwhalHoverSpan>(), 8);
    assert_eq!(size_of::<NarwhalHoverTargetDesc>(), 24);
    assert_eq!(size_of::<NarwhalHoverRequest>(), 112);
    assert_eq!(size_of::<NarwhalHoverPointSquare>(), 32);
    assert_eq!(size_of::<NarwhalHoverPoint2D>(), 16);
    assert_eq!(size_of::<NarwhalHoverSnapshotMeta>(), 128);

    let pts = [
        // 0: choice point
        NarwhalHoverProjectedPoint {
            x: 10.0,
            y: 20.0,
            valid: 1,
            reserved: 0,
        },
        // 1..5: polyline [(0,0), invalid, (2,0), (3,0)]
        NarwhalHoverProjectedPoint {
            x: 0.0,
            y: 0.0,
            valid: 1,
            reserved: 0,
        },
        NarwhalHoverProjectedPoint {
            x: 1.0,
            y: 0.0,
            valid: 0,
            reserved: 0,
        },
        NarwhalHoverProjectedPoint {
            x: 2.0,
            y: 0.0,
            valid: 1,
            reserved: 0,
        },
        NarwhalHoverProjectedPoint {
            x: 3.0,
            y: 0.0,
            valid: 1,
            reserved: 0,
        },
        // 5..8: valid triangle
        NarwhalHoverProjectedPoint {
            x: 10.0,
            y: 10.0,
            valid: 1,
            reserved: 0,
        },
        NarwhalHoverProjectedPoint {
            x: 20.0,
            y: 10.0,
            valid: 1,
            reserved: 0,
        },
        NarwhalHoverProjectedPoint {
            x: 15.0,
            y: 25.0,
            valid: 1,
            reserved: 0,
        },
    ];
    let pls = [NarwhalHoverSpan { start: 1, len: 4 }];
    let req = NarwhalHoverRequest {
        revision: 7,
        min_revision: 5,
        color: [1.0, 0.55, 0.15, 0.9],
        choice: NarwhalHoverTargetDesc {
            point_start: 0,
            point_count: 1,
            polyline_start: 0,
            polyline_count: 1,
            triangle_start: 5,
            triangle_count: 1,
        },
        base: NarwhalHoverTargetDesc::default(),
        ext_ghost_polyline_start: 0,
        ext_ghost_polyline_count: 0,
        flags: FLAG_HAS_CHOICE,
        reserved: 0,
    };

    // 1. Null/zero-capacity sizing query returns STATUS_ERR_SHORT and exact counts in meta.
    let mut meta = NarwhalHoverSnapshotMeta::default();
    let st = unsafe {
        narwhal_ui_hover_highlight_snapshot(
            &req,
            size_of::<NarwhalHoverRequest>(),
            pts.as_ptr(),
            pts.len(),
            pls.as_ptr(),
            pls.len(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            0,
            &mut meta,
            size_of::<NarwhalHoverSnapshotMeta>(),
        )
    };
    assert_eq!(st, STATUS_ERR_SHORT);
    assert_eq!(meta.revision, 7);
    assert_eq!(meta.point_square_count, 1);
    assert_eq!(meta.line_vertex_count, 2);
    assert_eq!(meta.tri_vertex_count, 3);
    assert_eq!(meta.line_color, [1.0, 0.55, 0.15, 0.9]);
    assert_eq!(meta.face_color, [1.0, 0.55, 0.15, 0.35]);

    // 2. Short capacity on ONLY one geometry buffer leaves ALL geometry buffers completely untouched.
    let sentinel_sq = NarwhalHoverPointSquare {
        x0: -99.0,
        y0: -98.0,
        x1: -97.0,
        y1: -96.0,
    };
    let sentinel_pt = NarwhalHoverPoint2D { x: -77.0, y: -66.0 };
    let mut sq_buf = [sentinel_sq; 2];
    let mut ln_buf = [sentinel_pt; 4];
    let mut tr_buf = [sentinel_pt; 2]; // capacity 2 < required 3!
    let st_short = unsafe {
        narwhal_ui_hover_highlight_snapshot(
            &req,
            size_of::<NarwhalHoverRequest>(),
            pts.as_ptr(),
            pts.len(),
            pls.as_ptr(),
            pls.len(),
            sq_buf.as_mut_ptr(),
            sq_buf.len(),
            ln_buf.as_mut_ptr(),
            ln_buf.len(),
            tr_buf.as_mut_ptr(),
            tr_buf.len(),
            &mut meta,
            size_of::<NarwhalHoverSnapshotMeta>(),
        )
    };
    assert_eq!(st_short, STATUS_ERR_SHORT);
    assert_eq!(sq_buf, [sentinel_sq; 2]);
    assert_eq!(ln_buf, [sentinel_pt; 4]);
    assert_eq!(tr_buf, [sentinel_pt; 2]);

    // 3. Exact capacity succeeds and writes exact expected geometry.
    let mut tr_ok = [sentinel_pt; 3];
    let st_ok = unsafe {
        narwhal_ui_hover_highlight_snapshot(
            &req,
            size_of::<NarwhalHoverRequest>(),
            pts.as_ptr(),
            pts.len(),
            pls.as_ptr(),
            pls.len(),
            sq_buf.as_mut_ptr(),
            1,
            ln_buf.as_mut_ptr(),
            2,
            tr_ok.as_mut_ptr(),
            3,
            &mut meta,
            size_of::<NarwhalHoverSnapshotMeta>(),
        )
    };
    assert_eq!(st_ok, STATUS_OK);
    assert_eq!(
        sq_buf[0],
        NarwhalHoverPointSquare {
            x0: 6.0,
            y0: 16.0,
            x1: 14.0,
            y1: 24.0,
        }
    );
    assert_eq!(sq_buf[1], sentinel_sq);
    assert_eq!(
        ln_buf[..2],
        [
            NarwhalHoverPoint2D { x: 2.0, y: 0.0 },
            NarwhalHoverPoint2D { x: 3.0, y: 0.0 },
        ]
    );
    assert_eq!(
        tr_ok,
        [
            NarwhalHoverPoint2D { x: 10.0, y: 10.0 },
            NarwhalHoverPoint2D { x: 20.0, y: 10.0 },
            NarwhalHoverPoint2D { x: 15.0, y: 25.0 },
        ]
    );
}

#[test]
fn c_abi_rejects_bad_pointers_sizes_flags_bounds_overlaps_and_stale_revisions() {
    let req = NarwhalHoverRequest {
        revision: 1,
        min_revision: 1,
        color: [1.0, 0.55, 0.15, 1.0],
        choice: NarwhalHoverTargetDesc::default(),
        base: NarwhalHoverTargetDesc::default(),
        ext_ghost_polyline_start: 0,
        ext_ghost_polyline_count: 0,
        flags: FLAG_GUIDE_PRESENT,
        reserved: 0,
    };
    let sentinel_meta = NarwhalHoverSnapshotMeta {
        revision: 999,
        point_square_count: 888,
        line_vertex_count: 777,
        tri_vertex_count: 666,
        point_color: [0.1; 4],
        line_color: [0.2; 4],
        face_color: [0.3; 4],
    };
    let mut meta = sentinel_meta;

    // Wrong request/meta byte sizes.
    assert_eq!(
        unsafe {
            narwhal_ui_hover_highlight_snapshot(
                &req,
                size_of::<NarwhalHoverRequest>() - 1,
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
                size_of::<NarwhalHoverSnapshotMeta>(),
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(meta, sentinel_meta);

    // Null request or null out_meta.
    assert_eq!(
        unsafe {
            narwhal_ui_hover_highlight_snapshot(
                ptr::null(),
                size_of::<NarwhalHoverRequest>(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
                size_of::<NarwhalHoverSnapshotMeta>(),
            )
        },
        STATUS_ERR_ARG
    );

    // Unknown flag bits / nonzero reserved.
    let mut bad_req = req;
    bad_req.flags = 1 << 7;
    assert_eq!(
        unsafe {
            narwhal_ui_hover_highlight_snapshot(
                &bad_req,
                size_of::<NarwhalHoverRequest>(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
                size_of::<NarwhalHoverSnapshotMeta>(),
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(meta, sentinel_meta);

    // Stale revision -> STATUS_ERR_STALE, zero writes.
    let mut stale_req = req;
    stale_req.revision = 2;
    stale_req.min_revision = 3;
    assert_eq!(
        unsafe {
            narwhal_ui_hover_highlight_snapshot(
                &stale_req,
                size_of::<NarwhalHoverRequest>(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
                size_of::<NarwhalHoverSnapshotMeta>(),
            )
        },
        STATUS_ERR_STALE
    );
    assert_eq!(meta, sentinel_meta);

    // Bound exceeded -> STATUS_ERR_BOUND.
    let dummy_pt = NarwhalHoverProjectedPoint::default();
    let dummy_pl = NarwhalHoverSpan::default();
    let mut dummy_sq = NarwhalHoverPointSquare::default();
    assert_eq!(
        unsafe {
            narwhal_ui_hover_highlight_snapshot(
                &req,
                size_of::<NarwhalHoverRequest>(),
                &dummy_pt,
                MAX_PROJECTED_POINTS + 1,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
                size_of::<NarwhalHoverSnapshotMeta>(),
            )
        },
        STATUS_ERR_BOUND
    );
    assert_eq!(
        unsafe {
            narwhal_ui_hover_highlight_snapshot(
                &req,
                size_of::<NarwhalHoverRequest>(),
                ptr::null(),
                0,
                &dummy_pl,
                MAX_POLYLINES + 1,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
                size_of::<NarwhalHoverSnapshotMeta>(),
            )
        },
        STATUS_ERR_BOUND
    );
    assert_eq!(
        unsafe {
            narwhal_ui_hover_highlight_snapshot(
                &req,
                size_of::<NarwhalHoverRequest>(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                &mut dummy_sq,
                MAX_OUTPUT_ITEMS + 1,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                &mut meta,
                size_of::<NarwhalHoverSnapshotMeta>(),
            )
        },
        STATUS_ERR_BOUND
    );

    // Overlapping output buffers -> STATUS_ERR_ARG.
    let mut shared = [NarwhalHoverPoint2D::default(); 2];
    assert_eq!(
        unsafe {
            narwhal_ui_hover_highlight_snapshot(
                &req,
                size_of::<NarwhalHoverRequest>(),
                ptr::null(),
                0,
                ptr::null(),
                0,
                ptr::null_mut(),
                0,
                shared.as_mut_ptr(),
                2,
                shared.as_mut_ptr(),
                2,
                &mut meta,
                size_of::<NarwhalHoverSnapshotMeta>(),
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(meta, sentinel_meta);
}
