//! Independent literal control, DrawList, and C ABI boundary tests for `ui_snap_marker` (#822).

use narwhal_ui_core::ui_snap_marker::{
    narwhal_ui_snap_marker_abi, narwhal_ui_snap_marker_build, snap_marker, NarwhalSnapMarkerInput,
    NarwhalSnapMarkerOutput, PaneId, SnapMarkerStyle, UiError, FLAG_HAS_PROJECTED_XY,
    FLAG_HAS_SNAP_PANE, MAX_HALF_SIZE, MAX_LABEL_BYTES, STATUS_ERR_ARG, STATUS_ERR_OVERFLOW,
    STATUS_ERR_SHORT, STATUS_OK,
};

fn default_c_input(
    pane: PaneId,
    snap_pane: Option<PaneId>,
    projected_xy: Option<[f64; 2]>,
    half_size: f64,
    revision: u64,
) -> NarwhalSnapMarkerInput {
    let style = SnapMarkerStyle::default();
    let mut flags = 0u32;
    let (spx, spy) = match snap_pane {
        Some(p) => {
            flags |= FLAG_HAS_SNAP_PANE;
            (p.x, p.y)
        }
        None => (0, 0),
    };
    let (px, py) = match projected_xy {
        Some([x, y]) => {
            flags |= FLAG_HAS_PROJECTED_XY;
            (x, y)
        }
        None => (0.0, 0.0),
    };
    NarwhalSnapMarkerInput {
        pane_x: pane.x,
        pane_y: pane.y,
        snap_pane_x: spx,
        snap_pane_y: spy,
        projected_x: px,
        projected_y: py,
        half_size,
        outline_color: style.outline_color,
        label_color: style.label_color,
        label_font_size: style.label_font_size,
        revision,
        label_font_id: style.label_font_id,
        flags,
        reserved: [0, 0],
    }
}

fn sentinel_output() -> NarwhalSnapMarkerOutput {
    NarwhalSnapMarkerOutput {
        revision: 0xDEAD_BEEF_CAFE_BABE,
        visible: 99,
        endpoint_count: 99,
        has_label: 99,
        label_font_id: 99,
        endpoints: [-999.0; 16],
        label_baseline: [-888.0, -777.0],
        outline_color: [-1.0; 4],
        label_color: [-2.0; 4],
        label_font_size: -3.0,
        label_len: 9999,
    }
}

#[test]
fn literal_control_100_50_h4_ordered_eight_endpoints_and_baseline() {
    let pane = PaneId::new(10, 20);
    let style = SnapMarkerStyle::default();
    let snap = snap_marker(
        pane,
        Some(pane),
        Some([100.0, 50.0]),
        4.0,
        b"End",
        style,
        42,
    )
    .expect("valid snap marker");

    // Independent literal control from arithmetic: x=100, y=50, h=4.
    let expected_endpoints = vec![
        [96.0, 46.0],
        [104.0, 46.0],
        [104.0, 46.0],
        [104.0, 54.0],
        [104.0, 54.0],
        [96.0, 54.0],
        [96.0, 54.0],
        [96.0, 46.0],
    ];
    assert_eq!(snap.line_endpoints, expected_endpoints);
    assert_eq!(snap.label_baseline, Some([108.0, 52.0]));
    assert_eq!(snap.label_utf8, b"End");
    assert_eq!(snap.filled_triangle_count(), 0);
    assert_eq!(snap.item_count(), 2);
    assert_eq!(snap.style, style);
    assert_eq!(snap.revision, 42);
    assert!(!snap.is_empty());

    // Verify DrawList emission: OP_LINES (5) + OP_TEXT (6), zero OP_TRIS (4) / OP_RECT (3).
    let encoded = snap.encode_draw_list(800, 600, 1).expect("valid draw list");
    assert_eq!(&encoded[0..4], b"NWDL");
    let record_count = u32::from_le_bytes(encoded[8..12].try_into().unwrap());
    assert_eq!(record_count, 2);
    let op0 = u32::from_le_bytes(encoded[32..36].try_into().unwrap());
    let op1 = u32::from_le_bytes(encoded[32 + 48..36 + 48].try_into().unwrap());
    assert_eq!(op0, 5, "first record must be OP_LINES");
    assert_eq!(op1, 6, "second record must be OP_TEXT");
}

#[test]
fn source_parity_baseline_with_default_7px_half_size() {
    // Matches narwhal3d/ui.py:16470 `_draw_text(x + h + 4, y + h - 2, ...)`.
    let pane = PaneId::new(0, 0);
    let snap = snap_marker(
        pane,
        Some(pane),
        Some([200.0, 120.0]),
        7.0,
        b"Near",
        SnapMarkerStyle::default(),
        1,
    )
    .expect("valid snap marker");

    assert_eq!(snap.label_baseline, Some([211.0, 125.0]));
    assert_eq!(snap.line_endpoints.len(), 8);
    assert_eq!(snap.line_endpoints[0], [193.0, 113.0]);
    assert_eq!(snap.line_endpoints[7], [193.0, 113.0]);
}

#[test]
fn different_pane_or_projection_miss_yields_empty_snapshot_not_error() {
    let style = SnapMarkerStyle::default();

    // Pane mismatch -> empty snapshot, 0 items, not an error.
    let mismatch = snap_marker(
        PaneId::new(0, 0),
        Some(PaneId::new(640, 0)),
        Some([100.0, 50.0]),
        4.0,
        b"End",
        style,
        7,
    )
    .expect("pane mismatch must be valid empty snapshot");
    assert!(mismatch.is_empty());
    assert_eq!(mismatch.line_endpoints.len(), 0);
    assert_eq!(mismatch.label_baseline, None);
    assert!(mismatch.label_utf8.is_empty());
    assert_eq!(mismatch.item_count(), 0);
    assert_eq!(mismatch.revision, 7);

    // Projection miss -> empty snapshot, 0 items, not an error.
    let miss = snap_marker(
        PaneId::new(0, 0),
        Some(PaneId::new(0, 0)),
        None,
        4.0,
        b"End",
        style,
        8,
    )
    .expect("projection miss must be valid empty snapshot");
    assert!(miss.is_empty());
    assert_eq!(miss.line_endpoints.len(), 0);
    assert_eq!(miss.label_baseline, None);
    assert!(miss.label_utf8.is_empty());
    assert_eq!(miss.item_count(), 0);
    assert_eq!(miss.revision, 8);

    // Emitting an empty snapshot to DrawList produces 0 records.
    let encoded = miss
        .encode_draw_list(800, 600, 1)
        .expect("valid empty list");
    let record_count = u32::from_le_bytes(encoded[8..12].try_into().unwrap());
    assert_eq!(record_count, 0);

    // Unrestricted snap_pane (None) matches any pane.
    let unrestricted = snap_marker(
        PaneId::new(640, 360),
        None,
        Some([100.0, 50.0]),
        4.0,
        b"Mid",
        style,
        9,
    )
    .expect("None snap_pane matches any pane");
    assert_eq!(unrestricted.line_endpoints.len(), 8);
    assert_eq!(unrestricted.item_count(), 2);
}

#[test]
fn utf8_label_preserved_byte_for_byte_and_empty_label_keeps_outline() {
    let pane = PaneId::new(0, 0);
    let style = SnapMarkerStyle::default();
    let label = "近点 λ".as_bytes();
    assert_eq!(
        label,
        &[0xe8, 0xbf, 0x91, 0xe7, 0x82, 0xb9, 0x20, 0xce, 0xbb]
    );

    let snap = snap_marker(pane, Some(pane), Some([100.0, 50.0]), 4.0, label, style, 10)
        .expect("UTF-8 label must succeed");
    assert_eq!(snap.label_utf8, label);
    assert_eq!(snap.line_endpoints.len(), 8);
    assert_eq!(snap.item_count(), 2);

    // Empty label keeps all 8 outline endpoints and emits 1 DrawList record (OP_LINES only).
    let unlabeled = snap_marker(pane, Some(pane), Some([100.0, 50.0]), 4.0, b"", style, 11)
        .expect("empty label must succeed");
    assert_eq!(unlabeled.line_endpoints.len(), 8);
    assert!(unlabeled.label_utf8.is_empty());
    assert_eq!(unlabeled.item_count(), 1);
    assert_eq!(unlabeled.label_baseline, Some([108.0, 52.0]));

    let encoded = unlabeled
        .encode_draw_list(800, 600, 1)
        .expect("valid outline-only draw list");
    let record_count = u32::from_le_bytes(encoded[8..12].try_into().unwrap());
    assert_eq!(record_count, 1);
    let op0 = u32::from_le_bytes(encoded[32..36].try_into().unwrap());
    assert_eq!(op0, 5, "outline-only record must be OP_LINES");
}

#[test]
fn physical_pixel_half_size_is_not_double_scaled_across_host_scales_and_zoom() {
    let pane = PaneId::new(0, 0);
    let style = SnapMarkerStyle::default();
    let base_logical_h = 7.0;

    // 1x, 1.25x, 2x host scales: caller supplies physical-pixel h = base_logical_h * scale.
    // Producer must use h directly without multiplying by scale a second time.
    for (scale, expected_h) in [
        (1.0_f64, 7.0_f64),
        (1.25_f64, 8.75_f64),
        (2.0_f64, 14.0_f64),
    ] {
        let physical_h = base_logical_h * scale;
        assert_eq!(physical_h, expected_h);

        let snap = snap_marker(
            pane,
            Some(pane),
            Some([300.0, 200.0]),
            physical_h,
            b"End",
            style,
            1,
        )
        .expect("valid scaled marker");

        let min_x = snap.line_endpoints[0][0];
        let max_x = snap.line_endpoints[1][0];
        let min_y = snap.line_endpoints[0][1];
        let max_y = snap.line_endpoints[3][1];
        assert_eq!(max_x - min_x, 2.0 * expected_h);
        assert_eq!(max_y - min_y, 2.0 * expected_h);
        assert_eq!(
            snap.label_baseline,
            Some([300.0 + expected_h + 4.0, 200.0 + expected_h - 2.0])
        );
    }

    // Zoom invariance: two different zoom levels projecting to screen points keep identical
    // pixel box extent.
    let zoom_near = snap_marker(pane, Some(pane), Some([50.0, 75.0]), 7.0, b"Near", style, 1)
        .expect("zoom near");
    let zoom_far = snap_marker(
        pane,
        Some(pane),
        Some([512.5, 420.25]),
        7.0,
        b"Near",
        style,
        2,
    )
    .expect("zoom far");
    assert_eq!(
        zoom_near.line_endpoints[1][0] - zoom_near.line_endpoints[0][0],
        14.0
    );
    assert_eq!(
        zoom_far.line_endpoints[1][0] - zoom_far.line_endpoints[0][0],
        14.0
    );
}

#[test]
fn rust_api_rejects_invalid_inputs_without_panicking() {
    let pane = PaneId::new(0, 0);
    let style = SnapMarkerStyle::default();

    // Non-finite coordinates and invalid half_size.
    assert_eq!(
        snap_marker(
            pane,
            Some(pane),
            Some([f64::NAN, 50.0]),
            4.0,
            b"End",
            style,
            1
        ),
        Err(UiError::InvalidNumber)
    );
    assert_eq!(
        snap_marker(
            pane,
            Some(pane),
            Some([100.0, f64::INFINITY]),
            4.0,
            b"End",
            style,
            1
        ),
        Err(UiError::InvalidNumber)
    );
    assert_eq!(
        snap_marker(pane, Some(pane), Some([100.0, 50.0]), 0.0, b"End", style, 1),
        Err(UiError::InvalidNumber)
    );
    assert_eq!(
        snap_marker(
            pane,
            Some(pane),
            Some([100.0, 50.0]),
            -4.0,
            b"End",
            style,
            1
        ),
        Err(UiError::InvalidNumber)
    );
    assert_eq!(
        snap_marker(
            pane,
            Some(pane),
            Some([100.0, 50.0]),
            MAX_HALF_SIZE + 1.0,
            b"End",
            style,
            1
        ),
        Err(UiError::InvalidNumber)
    );

    // Invalid UTF-8, interior NUL, and oversized label.
    assert_eq!(
        snap_marker(
            pane,
            Some(pane),
            Some([100.0, 50.0]),
            4.0,
            &[0xff, 0xfe],
            style,
            1
        ),
        Err(UiError::InvalidLabel)
    );
    assert_eq!(
        snap_marker(
            pane,
            Some(pane),
            Some([100.0, 50.0]),
            4.0,
            b"End\0",
            style,
            1
        ),
        Err(UiError::InvalidLabel)
    );
    let too_long = vec![b'a'; MAX_LABEL_BYTES + 1];
    assert_eq!(
        snap_marker(
            pane,
            Some(pane),
            Some([100.0, 50.0]),
            4.0,
            &too_long,
            style,
            1
        ),
        Err(UiError::InvalidLabel)
    );

    // Invalid style.
    let bad_font = SnapMarkerStyle {
        label_font_size: 0.0,
        ..style
    };
    assert_eq!(
        snap_marker(
            pane,
            Some(pane),
            Some([100.0, 50.0]),
            4.0,
            b"End",
            bad_font,
            1
        ),
        Err(UiError::InvalidStyle)
    );
    let bad_color = SnapMarkerStyle {
        outline_color: [f64::NAN, 0.0, 0.0, 1.0],
        ..style
    };
    assert_eq!(
        snap_marker(
            pane,
            Some(pane),
            Some([100.0, 50.0]),
            4.0,
            b"End",
            bad_color,
            1
        ),
        Err(UiError::InvalidNumber)
    );

    // Coordinate overflow beyond DrawList text bounds.
    assert_eq!(
        snap_marker(pane, Some(pane), Some([1e9, 50.0]), 4.0, b"End", style, 1),
        Err(UiError::Overflow)
    );
}

#[test]
fn c_abi_valid_round_trip_and_hidden_cases() {
    assert_eq!(narwhal_ui_snap_marker_abi(), 1);

    let pane = PaneId::new(10, 20);
    let input = default_c_input(pane, Some(pane), Some([100.0, 50.0]), 4.0, 123);
    let label = "近点 λ".as_bytes();
    let mut output = sentinel_output();
    let mut out_label = [0xAAu8; 32];
    let mut needed = 999usize;

    let status = unsafe {
        narwhal_ui_snap_marker_build(
            &input,
            std::mem::size_of::<NarwhalSnapMarkerInput>(),
            label.as_ptr(),
            label.len(),
            &mut output,
            std::mem::size_of::<NarwhalSnapMarkerOutput>(),
            out_label.as_mut_ptr(),
            out_label.len(),
            &mut needed,
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(needed, label.len());
    assert_eq!(output.revision, 123);
    assert_eq!(output.visible, 1);
    assert_eq!(output.endpoint_count, 8);
    assert_eq!(output.has_label, 1);
    assert_eq!(output.label_len, label.len() as u64);
    assert_eq!(
        output.endpoints,
        [
            96.0, 46.0, 104.0, 46.0, 104.0, 46.0, 104.0, 54.0, 104.0, 54.0, 96.0, 54.0, 96.0, 54.0,
            96.0, 46.0,
        ]
    );
    assert_eq!(output.label_baseline, [108.0, 52.0]);
    assert_eq!(&out_label[..needed], label);

    // Hidden case (pane mismatch): STATUS_OK, visible=0, endpoint_count=0, needed=0.
    let hidden_input = default_c_input(
        PaneId::new(10, 20),
        Some(PaneId::new(999, 20)),
        Some([100.0, 50.0]),
        4.0,
        124,
    );
    let status = unsafe {
        narwhal_ui_snap_marker_build(
            &hidden_input,
            std::mem::size_of::<NarwhalSnapMarkerInput>(),
            label.as_ptr(),
            label.len(),
            &mut output,
            std::mem::size_of::<NarwhalSnapMarkerOutput>(),
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(output.visible, 0);
    assert_eq!(output.endpoint_count, 0);
    assert_eq!(output.has_label, 0);
    assert_eq!(output.label_len, 0);
    assert_eq!(needed, 0);
    assert_eq!(output.revision, 124);

    // Empty label with null out_label / zero capacity keeps all 8 outline endpoints.
    let status = unsafe {
        narwhal_ui_snap_marker_build(
            &input,
            std::mem::size_of::<NarwhalSnapMarkerInput>(),
            std::ptr::null(),
            0,
            &mut output,
            std::mem::size_of::<NarwhalSnapMarkerOutput>(),
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    assert_eq!(status, STATUS_OK);
    assert_eq!(output.visible, 1);
    assert_eq!(output.endpoint_count, 8);
    assert_eq!(output.has_label, 0);
    assert_eq!(needed, 0);
}

#[test]
fn c_abi_short_capacity_leaves_no_partial_snapshot() {
    let pane = PaneId::new(0, 0);
    let input = default_c_input(pane, Some(pane), Some([100.0, 50.0]), 4.0, 55);
    let label = "近点 λ".as_bytes(); // 9 bytes
    let sentinel = sentinel_output();
    let mut output = sentinel;
    let mut short_buf = [0x5Au8; 4];
    let mut needed = 0usize;

    let status = unsafe {
        narwhal_ui_snap_marker_build(
            &input,
            std::mem::size_of::<NarwhalSnapMarkerInput>(),
            label.as_ptr(),
            label.len(),
            &mut output,
            std::mem::size_of::<NarwhalSnapMarkerOutput>(),
            short_buf.as_mut_ptr(),
            short_buf.len(),
            &mut needed,
        )
    };
    assert_eq!(status, STATUS_ERR_SHORT);
    assert_eq!(needed, label.len());
    assert_eq!(
        output, sentinel,
        "output struct must be completely untouched on short capacity"
    );
    assert_eq!(
        short_buf, [0x5Au8; 4],
        "short label buffer must be untouched"
    );
}

#[test]
fn c_abi_rejects_null_size_alignment_overlap_invalid_utf8_nonfinite_and_overflow() {
    let pane = PaneId::new(0, 0);
    let input = default_c_input(pane, Some(pane), Some([100.0, 50.0]), 4.0, 1);
    let label = b"End";
    let sentinel = sentinel_output();
    let mut output = sentinel;
    let mut out_label = [0xCCu8; 16];
    let mut needed = 777usize;

    let in_sz = std::mem::size_of::<NarwhalSnapMarkerInput>();
    let out_sz = std::mem::size_of::<NarwhalSnapMarkerOutput>();

    // Null pointers.
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                std::ptr::null(),
                in_sz,
                label.as_ptr(),
                label.len(),
                &mut output,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &input,
                in_sz,
                label.as_ptr(),
                label.len(),
                std::ptr::null_mut(),
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &input,
                in_sz,
                label.as_ptr(),
                label.len(),
                &mut output,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                std::ptr::null_mut(),
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &input,
                in_sz,
                std::ptr::null(),
                3,
                &mut output,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &input,
                in_sz,
                label.as_ptr(),
                label.len(),
                &mut output,
                out_sz,
                std::ptr::null_mut(),
                4,
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Wrong struct byte sizes.
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &input,
                in_sz - 1,
                label.as_ptr(),
                label.len(),
                &mut output,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &input,
                in_sz,
                label.as_ptr(),
                label.len(),
                &mut output,
                out_sz - 1,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Misaligned output pointer.
    let mut raw = [0u8; 512];
    let misaligned_out = unsafe { raw.as_mut_ptr().add(1) as *mut NarwhalSnapMarkerOutput };
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &input,
                in_sz,
                label.as_ptr(),
                label.len(),
                misaligned_out,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Overlapping out_label and label_utf8.
    let mut shared = *b"End12345";
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &input,
                in_sz,
                shared.as_ptr(),
                3,
                &mut output,
                out_sz,
                shared.as_mut_ptr(),
                shared.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Invalid UTF-8.
    let bad_utf8 = [0xffu8, 0xfeu8];
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &input,
                in_sz,
                bad_utf8.as_ptr(),
                bad_utf8.len(),
                &mut output,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Non-finite input.
    let mut nan_input = input;
    nan_input.projected_x = f64::NAN;
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &nan_input,
                in_sz,
                label.as_ptr(),
                label.len(),
                &mut output,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Unknown flag bits / nonzero reserved.
    let mut bad_flags = input;
    bad_flags.flags |= 1 << 7;
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &bad_flags,
                in_sz,
                label.as_ptr(),
                label.len(),
                &mut output,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );
    let mut bad_reserved = input;
    bad_reserved.reserved[0] = 1;
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &bad_reserved,
                in_sz,
                label.as_ptr(),
                label.len(),
                &mut output,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_ARG
    );

    // Coordinate overflow.
    let mut overflow_input = input;
    overflow_input.projected_x = 1e9;
    assert_eq!(
        unsafe {
            narwhal_ui_snap_marker_build(
                &overflow_input,
                in_sz,
                label.as_ptr(),
                label.len(),
                &mut output,
                out_sz,
                out_label.as_mut_ptr(),
                out_label.len(),
                &mut needed,
            )
        },
        STATUS_ERR_OVERFLOW
    );

    // Verify none of the error paths mutated caller outputs.
    assert_eq!(output, sentinel);
    assert_eq!(out_label, [0xCCu8; 16]);
    assert_eq!(needed, 777);
}
