//! Independent literal controls and C ABI safety tests for `ui_preview_pass_consumer` (#824).

use narwhal_ui_core::ui_preview_pass_consumer::{
    narwhal_ui_preview_pass_abi, narwhal_ui_preview_pass_build, narwhal_ui_preview_pass_color,
    preview_command_color, preview_pass, NarwhalPreviewColorInput, NarwhalPreviewPolylineSpan,
    NarwhalPreviewStrokeOut, PreviewStrokeKind, UiError, EXACT_PREVIEW_COLOR, STATUS_ERR_ARG,
    STATUS_ERR_SHORT, STATUS_OK,
};
use std::mem::size_of;

const THEME_WIRE: [f64; 3] = [0.2, 0.3, 0.4];
const OP_COLOR: [f64; 4] = [0.9, 0.8, 0.7, 1.0];

#[test]
fn three_point_polyline_yields_exact_four_endpoints() {
    let poly: [[f64; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 2.0, 0.0]];
    let dynamic: [&[[f64; 3]]; 1] = [&poly];
    let strokes = preview_pass(
        &[],
        &dynamic,
        &[],
        "Line",
        Some([255, 0, 0]),
        THEME_WIRE,
        OP_COLOR,
        7,
    )
    .expect("valid 3-point polyline");

    assert_eq!(strokes.len(), 1);
    assert_eq!(strokes[0].kind, PreviewStrokeKind::Dynamic);
    assert_eq!(strokes[0].color, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(strokes[0].revision, 7);
    assert_eq!(
        strokes[0].endpoints,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 2.0, 0.0],
        ]
    );
}

#[test]
fn empty_and_singleton_polylines_contribute_zero_endpoints_and_separate_polylines_stay_disconnected(
) {
    let empty: [[f64; 3]; 0] = [];
    let single: [[f64; 3]; 1] = [[5.0, 6.0, 7.0]];
    let seg_a: [[f64; 3]; 2] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let seg_b: [[f64; 3]; 2] = [[10.0, 0.0, 0.0], [11.0, 0.0, 0.0]];

    let dynamic: [&[[f64; 3]]; 4] = [&empty, &single, &seg_a, &seg_b];
    let strokes = preview_pass(
        &[],
        &dynamic,
        &[],
        "Line",
        Some([255, 0, 0]),
        THEME_WIRE,
        OP_COLOR,
        1,
    )
    .expect("valid mixed polylines");

    assert_eq!(strokes.len(), 2);
    assert_eq!(strokes[0].endpoints, vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
    assert_eq!(
        strokes[1].endpoints,
        vec![[10.0, 0.0, 0.0], [11.0, 0.0, 0.0]]
    );
}

#[test]
fn output_order_is_exact_dynamic_section_with_per_pass_colors() {
    let e_poly: [[f64; 3]; 2] = [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let d_poly: [[f64; 3]; 2] = [[1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    let s_poly: [[f64; 3]; 2] = [[3.0, 0.0, 0.0], [4.0, 0.0, 0.0]];

    let exact: [&[[f64; 3]]; 1] = [&e_poly];
    let dynamic: [&[[f64; 3]]; 1] = [&d_poly];
    let section: [&[[f64; 3]]; 1] = [&s_poly];

    let strokes = preview_pass(
        &exact,
        &dynamic,
        &section,
        "Line",
        Some([255, 0, 0]),
        THEME_WIRE,
        OP_COLOR,
        42,
    )
    .expect("valid E, D, S pass");

    assert_eq!(strokes.len(), 3);
    assert_eq!(strokes[0].kind, PreviewStrokeKind::Exact);
    assert_eq!(strokes[0].color, [0.92, 0.92, 0.92, 1.0]);
    assert_eq!(strokes[0].color, EXACT_PREVIEW_COLOR);
    assert_eq!(strokes[0].endpoints, vec![[0.0, 0.0, 0.0], [0.0, 0.0, 1.0]]);

    assert_eq!(strokes[1].kind, PreviewStrokeKind::Dynamic);
    assert_eq!(strokes[1].color, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(strokes[1].endpoints, vec![[1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]);

    assert_eq!(strokes[2].kind, PreviewStrokeKind::Section);
    assert_eq!(strokes[2].color, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(strokes[2].endpoints, vec![[3.0, 0.0, 0.0], [4.0, 0.0, 0.0]]);
}

#[test]
fn layer_color_classification_handles_rgb_black_missing_and_non_sketch_operations() {
    assert_eq!(
        preview_command_color("Line", Some([255, 0, 0]), THEME_WIRE, OP_COLOR),
        Ok([1.0, 0.0, 0.0, 1.0])
    );
    assert_eq!(
        preview_command_color("Curve", Some([0, 180, 255]), THEME_WIRE, OP_COLOR),
        Ok([0.0, 180.0 / 255.0, 1.0, 1.0])
    );
    // Black layer falls back to supplied theme wire with alpha 1.0.
    assert_eq!(
        preview_command_color("Line", Some([0, 0, 0]), THEME_WIRE, OP_COLOR),
        Ok([0.2, 0.3, 0.4, 1.0])
    );
    // Missing layer / no document falls back to supplied theme wire with alpha 1.0.
    assert_eq!(
        preview_command_color("Circle", None, THEME_WIRE, OP_COLOR),
        Ok([0.2, 0.3, 0.4, 1.0])
    );
    // Non-sketch operations retain supplied operation colour.
    assert_eq!(
        preview_command_color("FilletEdge", Some([255, 0, 0]), THEME_WIRE, OP_COLOR),
        Ok(OP_COLOR)
    );
    assert_eq!(
        preview_command_color("ExtrudeCrv", Some([255, 0, 0]), THEME_WIRE, OP_COLOR),
        Ok(OP_COLOR)
    );
    // Case-insensitive match for all sketch commands.
    for cmd in [
        "line",
        "Polyline",
        "CURVE",
        "InterpCrv",
        "HandleCurve",
        "Arc",
        "Circle",
        "Ellipse",
        "Rectangle",
        "Polygon",
        "Parabola",
        "Parabola3Pt",
        "Conic",
        "Spiral",
        "Helix",
        "TracePicture",
    ] {
        assert_eq!(
            preview_command_color(cmd, Some([255, 0, 0]), THEME_WIRE, OP_COLOR),
            Ok([1.0, 0.0, 0.0, 1.0]),
            "command {cmd}"
        );
    }
}

#[test]
fn non_finite_inputs_fail_atomically() {
    let valid_poly: [[f64; 3]; 2] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let nan_poly: [[f64; 3]; 2] = [[0.0, f64::NAN, 0.0], [1.0, 0.0, 0.0]];
    let inf_singleton: [[f64; 3]; 1] = [[f64::INFINITY, 0.0, 0.0]];

    let exact: [&[[f64; 3]]; 1] = [&valid_poly];
    let bad_dyn: [&[[f64; 3]]; 1] = [&nan_poly];
    let bad_sec: [&[[f64; 3]]; 1] = [&inf_singleton];

    assert_eq!(
        preview_pass(
            &exact,
            &bad_dyn,
            &[],
            "Line",
            Some([255, 0, 0]),
            THEME_WIRE,
            OP_COLOR,
            1
        ),
        Err(UiError::NonFiniteInput)
    );
    assert_eq!(
        preview_pass(
            &exact,
            &[],
            &bad_sec,
            "Line",
            Some([255, 0, 0]),
            THEME_WIRE,
            OP_COLOR,
            1
        ),
        Err(UiError::NonFiniteInput)
    );
    assert_eq!(
        preview_command_color("Line", None, [f64::NAN, 0.3, 0.4], OP_COLOR),
        Err(UiError::NonFiniteInput)
    );
    assert_eq!(
        preview_command_color(
            "FilletEdge",
            None,
            THEME_WIRE,
            [0.9, 0.8, f64::NEG_INFINITY, 1.0]
        ),
        Err(UiError::NonFiniteInput)
    );
}

#[test]
fn c_abi_struct_sizes_and_version() {
    assert_eq!(narwhal_ui_preview_pass_abi(), 1);
    assert_eq!(size_of::<NarwhalPreviewColorInput>(), 64);
    assert_eq!(size_of::<NarwhalPreviewPolylineSpan>(), 16);
    assert_eq!(size_of::<NarwhalPreviewStrokeOut>(), 56);
}

#[test]
fn c_abi_color_validation_and_round_trip() {
    let input = NarwhalPreviewColorInput {
        theme_wire: THEME_WIRE,
        operation_color: OP_COLOR,
        layer_rgb: [255, 0, 0],
        has_layer_rgb: 1,
        reserved: 0,
    };
    let sentinel = [-9.0_f64; 4];
    let mut out = sentinel;

    // Null input / null output / wrong size / wrong out_len / invalid UTF-8 / bad reserved.
    unsafe {
        assert_eq!(
            narwhal_ui_preview_pass_color(
                b"Line".as_ptr(),
                4,
                std::ptr::null(),
                size_of::<NarwhalPreviewColorInput>(),
                out.as_mut_ptr(),
                4
            ),
            STATUS_ERR_ARG
        );
        assert_eq!(out, sentinel);

        assert_eq!(
            narwhal_ui_preview_pass_color(
                b"Line".as_ptr(),
                4,
                &input,
                size_of::<NarwhalPreviewColorInput>() - 1,
                out.as_mut_ptr(),
                4
            ),
            STATUS_ERR_ARG
        );
        assert_eq!(out, sentinel);

        assert_eq!(
            narwhal_ui_preview_pass_color(
                b"Line".as_ptr(),
                4,
                &input,
                size_of::<NarwhalPreviewColorInput>(),
                std::ptr::null_mut(),
                4
            ),
            STATUS_ERR_ARG
        );

        let bad_utf8 = [0xff_u8, 0xfe_u8];
        assert_eq!(
            narwhal_ui_preview_pass_color(
                bad_utf8.as_ptr(),
                bad_utf8.len(),
                &input,
                size_of::<NarwhalPreviewColorInput>(),
                out.as_mut_ptr(),
                4
            ),
            STATUS_ERR_ARG
        );
        assert_eq!(out, sentinel);

        let bad_reserved = NarwhalPreviewColorInput {
            reserved: 1,
            ..input
        };
        assert_eq!(
            narwhal_ui_preview_pass_color(
                b"Line".as_ptr(),
                4,
                &bad_reserved,
                size_of::<NarwhalPreviewColorInput>(),
                out.as_mut_ptr(),
                4
            ),
            STATUS_ERR_ARG
        );
        assert_eq!(out, sentinel);

        // Valid round-trip.
        assert_eq!(
            narwhal_ui_preview_pass_color(
                b"Line".as_ptr(),
                4,
                &input,
                size_of::<NarwhalPreviewColorInput>(),
                out.as_mut_ptr(),
                4
            ),
            STATUS_OK
        );
        assert_eq!(out, [1.0, 0.0, 0.0, 1.0]);
    }
}

#[test]
fn c_abi_build_short_capacity_leaves_outputs_untouched_and_round_trips_ordered_eds() {
    let color_input = NarwhalPreviewColorInput {
        theme_wire: THEME_WIRE,
        operation_color: OP_COLOR,
        layer_rgb: [255, 0, 0],
        has_layer_rgb: 1,
        reserved: 0,
    };
    // Points:
    // 0..2: section S
    // 2..5: dynamic D (3-point -> 4 endpoints)
    // 5..7: exact E
    let points: Vec<f64> = vec![
        3.0, 0.0, 0.0, 4.0, 0.0, 0.0, // S (2 pts)
        0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, // D (3 pts)
        0.0, 0.0, 0.0, 0.0, 0.0, 1.0, // E (2 pts)
    ];
    // Deliberately supply spans in S, D, E order to prove native output reorders to E, D, S.
    let spans = [
        NarwhalPreviewPolylineSpan {
            kind: 2,
            point_start: 0,
            point_count: 2,
            reserved: 0,
        },
        NarwhalPreviewPolylineSpan {
            kind: 1,
            point_start: 2,
            point_count: 3,
            reserved: 0,
        },
        NarwhalPreviewPolylineSpan {
            kind: 0,
            point_start: 5,
            point_count: 2,
            reserved: 0,
        },
    ];

    let sentinel_stroke = NarwhalPreviewStrokeOut {
        kind: 99,
        endpoint_start: 77,
        endpoint_count: 88,
        reserved: 55,
        color: [-1.0; 4],
        revision: 999,
    };
    let mut strokes_short = [sentinel_stroke; 2];
    let mut endpoints_short = [-7.0_f64; 12]; // 4 endpoints capacity, need 8
    let mut out_sc = 0usize;
    let mut out_ec = 0usize;

    unsafe {
        // Short capacity: must return STATUS_ERR_SHORT, report needed (3, 8), and NOT touch buffers.
        let st = narwhal_ui_preview_pass_build(
            b"Line".as_ptr(),
            4,
            &color_input,
            size_of::<NarwhalPreviewColorInput>(),
            123,
            spans.as_ptr(),
            spans.len(),
            points.as_ptr(),
            7,
            strokes_short.as_mut_ptr(),
            strokes_short.len(),
            &mut out_sc,
            endpoints_short.as_mut_ptr(),
            4,
            &mut out_ec,
        );
        assert_eq!(st, STATUS_ERR_SHORT);
        assert_eq!(out_sc, 3);
        assert_eq!(out_ec, 8);
        assert_eq!(strokes_short, [sentinel_stroke; 2]);
        assert_eq!(endpoints_short, [-7.0_f64; 12]);

        // Full capacity round-trip.
        let mut strokes_out = [NarwhalPreviewStrokeOut::default(); 3];
        let mut endpoints_out = [0.0_f64; 8 * 3];
        let st2 = narwhal_ui_preview_pass_build(
            b"Line".as_ptr(),
            4,
            &color_input,
            size_of::<NarwhalPreviewColorInput>(),
            123,
            spans.as_ptr(),
            spans.len(),
            points.as_ptr(),
            7,
            strokes_out.as_mut_ptr(),
            strokes_out.len(),
            &mut out_sc,
            endpoints_out.as_mut_ptr(),
            8,
            &mut out_ec,
        );
        assert_eq!(st2, STATUS_OK);
        assert_eq!(out_sc, 3);
        assert_eq!(out_ec, 8);

        // Order: E, D, S
        assert_eq!(strokes_out[0].kind, 0);
        assert_eq!(strokes_out[0].endpoint_start, 0);
        assert_eq!(strokes_out[0].endpoint_count, 2);
        assert_eq!(strokes_out[0].color, [0.92, 0.92, 0.92, 1.0]);
        assert_eq!(strokes_out[0].revision, 123);

        assert_eq!(strokes_out[1].kind, 1);
        assert_eq!(strokes_out[1].endpoint_start, 2);
        assert_eq!(strokes_out[1].endpoint_count, 4);
        assert_eq!(strokes_out[1].color, [1.0, 0.0, 0.0, 1.0]);

        assert_eq!(strokes_out[2].kind, 2);
        assert_eq!(strokes_out[2].endpoint_start, 6);
        assert_eq!(strokes_out[2].endpoint_count, 2);
        assert_eq!(strokes_out[2].color, [1.0, 0.0, 0.0, 1.0]);

        assert_eq!(
            &endpoints_out[6..18],
            &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0]
        );
    }
}

#[test]
fn c_abi_build_rejects_null_nonfinite_overlap_and_bad_span() {
    let color_input = NarwhalPreviewColorInput {
        theme_wire: THEME_WIRE,
        operation_color: OP_COLOR,
        layer_rgb: [0, 0, 0],
        has_layer_rgb: 1,
        reserved: 0,
    };
    let mut points = [0.0, 0.0, 0.0, f64::NAN, 0.0, 0.0];
    let span = NarwhalPreviewPolylineSpan {
        kind: 1,
        point_start: 0,
        point_count: 2,
        reserved: 0,
    };
    let mut out_s = [NarwhalPreviewStrokeOut::default(); 2];
    let mut out_e = [-5.0_f64; 12];
    let mut sc = 999usize;
    let mut ec = 999usize;

    unsafe {
        // Non-finite point -> STATUS_ERR_ARG, zero writes even to counts.
        assert_eq!(
            narwhal_ui_preview_pass_build(
                b"Line".as_ptr(),
                4,
                &color_input,
                size_of::<NarwhalPreviewColorInput>(),
                1,
                &span,
                1,
                points.as_ptr(),
                2,
                out_s.as_mut_ptr(),
                2,
                &mut sc,
                out_e.as_mut_ptr(),
                4,
                &mut ec,
            ),
            STATUS_ERR_ARG
        );
        assert_eq!(sc, 999);
        assert_eq!(ec, 999);
        assert_eq!(out_e, [-5.0_f64; 12]);

        // Fix points, test overlapping points and out_endpoints.
        points[3] = 1.0;
        assert_eq!(
            narwhal_ui_preview_pass_build(
                b"Line".as_ptr(),
                4,
                &color_input,
                size_of::<NarwhalPreviewColorInput>(),
                1,
                &span,
                1,
                points.as_ptr(),
                2,
                out_s.as_mut_ptr(),
                2,
                &mut sc,
                points.as_mut_ptr(),
                2,
                &mut ec,
            ),
            STATUS_ERR_ARG
        );

        // Null out_stroke_count -> STATUS_ERR_ARG.
        assert_eq!(
            narwhal_ui_preview_pass_build(
                b"Line".as_ptr(),
                4,
                &color_input,
                size_of::<NarwhalPreviewColorInput>(),
                1,
                &span,
                1,
                points.as_ptr(),
                2,
                out_s.as_mut_ptr(),
                2,
                std::ptr::null_mut(),
                out_e.as_mut_ptr(),
                4,
                &mut ec,
            ),
            STATUS_ERR_ARG
        );

        // Out-of-bounds span slice -> STATUS_ERR_ARG.
        let bad_span = NarwhalPreviewPolylineSpan {
            kind: 1,
            point_start: 1,
            point_count: 2,
            reserved: 0,
        };
        assert_eq!(
            narwhal_ui_preview_pass_build(
                b"Line".as_ptr(),
                4,
                &color_input,
                size_of::<NarwhalPreviewColorInput>(),
                1,
                &bad_span,
                1,
                points.as_ptr(),
                2,
                out_s.as_mut_ptr(),
                2,
                &mut sc,
                out_e.as_mut_ptr(),
                4,
                &mut ec,
            ),
            STATUS_ERR_ARG
        );
    }
}
