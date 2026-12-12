//! Independent literal controls, scrolling/UTF-8 invariants, DrawList encoding,
//! and C ABI boundary safety tests for `ui_popup_paint_workspace_snapshot` (#829).

use narwhal_ui_core::ui_popup_paint_workspace_snapshot::*;

unsafe extern "C" fn fixed_measure(id: i64, kind: u32, _size: f64, width: *mut f64) -> u32 {
    let w = if id < 0 {
        60.0
    } else if kind == 0 {
        90.0
    } else {
        20.0
    };
    *width = w;
    0
}

#[allow(clippy::too_many_arguments)]
fn make_single_panel(
    rect: Rect,
    body: Rect,
    row_rects: Vec<Rect>,
    selected: Option<usize>,
    offset: f64,
    max_scroll: f64,
    up: Option<Rect>,
    down: Option<Rect>,
) -> Panel {
    let count = row_rects.len();
    Panel {
        start: 0,
        count,
        parent: None,
        selected,
        offset,
        rect,
        body,
        rows: row_rects,
        max_scroll,
        up,
        down,
        width: rect[2] - rect[0],
    }
}

/// Independent Literal Control 1:
/// x0=100, x1=300, row box=(100,20,300,42), scale=1, no children, shortcut measured width=20:
/// baseline=26, shortcut origin x=266, label origin x=128, label clip right=248,
/// checked glyph origin x=109.
#[test]
fn literal_control_1_row_decoration_arithmetic() {
    let panel = make_single_panel(
        [100.0, 0.0, 300.0, 100.0],
        [100.0, 0.0, 300.0, 100.0],
        vec![[100.0, 20.0, 300.0, 42.0]],
        Some(0),
        0.0,
        0.0,
        None,
        None,
    );
    let rows = vec![RowPresentation {
        label: "Wireframe".into(),
        shortcut: "Ctrl+W".into(),
        shortcut_width: 20.0,
        separator: false,
        enabled: true,
        has_children: false,
        has_action: true,
        danger: false,
        checked: true,
    }];
    let theme = PopupTheme::default();
    let region_bounds = [0.0, 0.0, 1000.0, 1000.0];

    let snap = popup_paint_snapshot(&[panel], &[""], &rows, region_bounds, 1.0, &theme, 7, 7, 42)
        .expect("valid snapshot");

    let shortcut = snap
        .items
        .iter()
        .find(|it| it.kind == PaintItemKind::ShortcutText)
        .expect("shortcut item");
    assert_eq!(shortcut.origin, [266.0, 26.0]);
    assert_eq!(shortcut.rect, [100.0, 20.0, 300.0, 42.0]);

    let label = snap
        .items
        .iter()
        .find(|it| it.kind == PaintItemKind::LabelText)
        .expect("label item");
    assert_eq!(label.origin, [128.0, 26.0]);
    assert_eq!(label.rect, [128.0, 20.0, 248.0, 42.0]);

    let checked = snap
        .items
        .iter()
        .find(|it| it.kind == PaintItemKind::CheckedGlyph)
        .expect("checked glyph");
    assert_eq!(checked.origin, [109.0, 26.0]);
    assert_eq!(checked.text, "✓");
    assert_eq!(checked.rect, [100.0, 20.0, 300.0, 42.0]);

    let selected = snap
        .items
        .iter()
        .find(|it| it.kind == PaintItemKind::SelectedRow)
        .expect("selected row fill");
    assert_eq!(selected.rect, [100.0, 20.0, 300.0, 42.0]);
    assert_eq!(selected.color, theme.accent);
}

/// Independent Literal Control 2:
/// Clip box=(100,20,300,42) against region bounds=(120,10,200,50), origin=(120,10):
/// local visible rect=(0,10,80,32). Touching rectangles at x=200 have empty intersection.
/// At a shared row boundary, existing Popup::hit retains its half-open ownership,
/// and translating pointer+snapshot together preserves the same row index.
#[test]
fn literal_control_2_clip_translate_touching_and_hit_invariance() {
    let clipped = rect_intersection([100.0, 20.0, 300.0, 42.0], [120.0, 10.0, 200.0, 50.0])
        .expect("finite")
        .expect("non-empty");
    assert_eq!(clipped, [120.0, 20.0, 200.0, 42.0]);

    let local = region_rect(clipped, [120.0, 10.0]).expect("translated");
    assert_eq!(local, [0.0, 10.0, 80.0, 32.0]);

    // Touching rectangles at x=200 have empty intersection.
    let touching =
        rect_intersection([100.0, 20.0, 200.0, 42.0], [200.0, 20.0, 300.0, 42.0]).expect("finite");
    assert_eq!(touching, None);

    // Half-open ownership at shared row boundary in existing Popup::hit
    let mut popup = Popup::new(1000.0, 800.0, 1.0);
    let structural_rows = vec![
        Row {
            child_start: 0,
            child_count: 0,
            separator: 0,
        },
        Row {
            child_start: 0,
            child_count: 0,
            separator: 0,
        },
    ];
    popup
        .open(structural_rows, 2, (120.0, 650.0), false, fixed_measure)
        .expect("open popup");
    let panel = &popup.panels[0];
    let r0 = panel.rows[0];
    let r1 = panel.rows[1];
    // Row 0 is above row 1; shared boundary is y = r0[1] == r1[3].
    assert_eq!(r0[1], r1[3]);
    let shared_y = r0[1];
    let probe_x = (r0[0] + r0[2]) * 0.5;
    // Half-open [y0, y1): shared_y belongs to row 0 (since r0[1] <= shared_y < r0[3])
    // and NOT row 1 (since shared_y < r1[3] is false).
    assert_eq!(popup.hit(probe_x, shared_y), Some((0, Part::Row(0))));
    assert_eq!(popup.hit(probe_x, shared_y - 1e-6), Some((0, Part::Row(1))));

    // Translating pointer + snapshot origin together preserves row index.
    let origin = [100.0, 200.0];
    let region_bounds = [origin[0], origin[1], origin[0] + 600.0, origin[1] + 600.0];
    let pres = vec![
        RowPresentation {
            label: "Row0".into(),
            has_action: true,
            ..Default::default()
        },
        RowPresentation {
            label: "Row1".into(),
            has_action: true,
            ..Default::default()
        },
    ];
    let mut popup_sel = popup.clone();
    popup_sel.panels[0].selected = Some(0);
    let snap = popup_paint_snapshot_from_popup(
        &popup_sel,
        "",
        &pres,
        region_bounds,
        &PopupTheme::default(),
        popup_sel.layout_revision,
        1,
    )
    .expect("snapshot");
    let sel_item = snap
        .items
        .iter()
        .find(|it| it.kind == PaintItemKind::SelectedRow)
        .expect("selected row");
    let local_px = probe_x - origin[0];
    let local_py = shared_y - origin[1];
    // Local point lies inside local selected row's half-open rect [x0,x1) x [y0,y1)
    assert!(sel_item.rect[0] <= local_px && local_px < sel_item.rect[2]);
    assert!(sel_item.rect[1] <= local_py && local_py < sel_item.rect[3]);
    // Converting back to window coordinates hits the exact same row index in Popup::hit.
    assert_eq!(
        popup_sel.hit(local_px + origin[0], local_py + origin[1]),
        Some((0, Part::Row(0)))
    );
}

/// Independent Literal Control 3:
/// Workspace regions (x=10,y=20,w=100,h=80) and (130,10,50,50) give union=(10,10,170,90);
/// zero-size and non-WINDOW regions are excluded.
#[test]
fn literal_control_3_workspace_bounds_union_and_exclusions() {
    let regions = [
        WorkspaceRegion {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 80.0,
            is_window: true,
        },
        WorkspaceRegion {
            x: 130.0,
            y: 10.0,
            width: 50.0,
            height: 50.0,
            is_window: true,
        },
        // Zero-size WINDOW region must be excluded
        WorkspaceRegion {
            x: -500.0,
            y: -500.0,
            width: 0.0,
            height: 100.0,
            is_window: true,
        },
        // Non-WINDOW region must be excluded
        WorkspaceRegion {
            x: 0.0,
            y: 0.0,
            width: 2000.0,
            height: 2000.0,
            is_window: false,
        },
    ];
    let union = workspace_bounds(&regions)
        .expect("valid")
        .expect("non-empty");
    assert_eq!(union, [10.0, 10.0, 170.0, 90.0]);

    // Empty / all-excluded returns Ok(None) (not an error)
    assert_eq!(workspace_bounds(&[]).expect("empty ok"), None);
    assert_eq!(workspace_bounds(&regions[2..]).expect("excluded ok"), None);
}

/// Independent Literal Control 4 + Meaningful Producer Mutation target:
/// Exercise source popup scrolling with enough rows to expose clipped first/last rows
/// and both arrow states; use UTF-8 labels/shortcuts "曲線 λ", "Ctrl+É", check "✓"
/// and child "›" without byte-count-as-width. Also explicitly asserts that a scrolled
/// fully hidden selected row produces ZERO items in the native snapshot (this is the
/// assertion that turns RED under the Issue #829 producer mutation).
#[test]
fn literal_control_4_scrolling_utf8_and_no_hidden_selected_row() {
    let mut popup = Popup::new(800.0, 220.0, 1.0);
    let row_count = 20usize;
    let structural: Vec<Row> = (0..row_count)
        .map(|_| Row {
            child_start: 0,
            child_count: 0,
            separator: 0,
        })
        .collect();
    popup
        .open(structural, row_count, (100.0, 200.0), true, fixed_measure)
        .expect("open scrolling popup");

    assert!(popup.panels[0].up.is_some(), "must scroll with 20 rows");
    assert!(popup.panels[0].down.is_some(), "must scroll with 20 rows");
    assert!(popup.panels[0].max_scroll > 50.0);

    // Scroll partially so both arrows are active AND row 0 is fully above panel.body!
    popup.panels[0].offset = 50.0;
    popup.layout();
    // Select row 0, which is now completely scrolled out above panel.body.
    popup.panels[0].selected = Some(0);
    let p = &popup.panels[0];
    assert!(
        rect_intersection(p.rows[0], p.body)
            .expect("finite")
            .is_none(),
        "row 0 must be fully hidden above body"
    );

    // Measure UTF-8 shortcuts via TextMetricCache (code points, never byte count).
    let epoch = TextMetricEpoch {
        font_instance: 1,
        font_revision: 1,
        size_bits: 12.0f64.to_bits(),
        dpi_scale_bits: 1.0f64.to_bits(),
        style_revision: 1,
        shaping_epoch: 1,
        text_revision: 1,
        wrap_width_bits: 0.0f64.to_bits(),
    };
    let mut cache = TextMetricCache::new(epoch).expect("metric cache");
    let shortcut_strs = ["Ctrl+É"; 20];
    // Deterministic width: 10 px per Unicode scalar value (6 chars = 60.0, NOT 7 UTF-8 bytes = 70.0)
    let widths = measure_shortcut_widths_with_cache(&mut cache, &shortcut_strs, |cps| {
        Ok((cps.len() as f64) * 10.0)
    })
    .expect("measured widths");
    assert_eq!(widths[0], 60.0);

    let presentations: Vec<RowPresentation> = (0..row_count)
        .map(|i| RowPresentation {
            label: format!("曲線 λ #{i}"),
            shortcut: "Ctrl+É".into(),
            shortcut_width: widths[i],
            separator: false,
            enabled: true,
            has_children: i % 2 == 1,
            has_action: true,
            danger: false,
            checked: i % 3 == 0,
        })
        .collect();

    let theme = PopupTheme::default();
    let snap = popup_paint_snapshot_from_popup(
        &popup,
        "曲線",
        &presentations,
        [0.0, 0.0, 800.0, 220.0],
        &theme,
        popup.layout_revision,
        99,
    )
    .expect("scrolling snapshot");

    // CRITICAL MUTATION GUARD: hidden selected row 0 MUST NOT emit selected fill or text!
    let hidden_row_items: Vec<&PaintItem> = snap
        .items
        .iter()
        .filter(|it| it.row_index == Some(0))
        .collect();
    assert!(
        hidden_row_items.is_empty(),
        "fully hidden scrolled selected row 0 must not appear in snapshot, found: {:?}",
        hidden_row_items
    );

    // Both scroll arrows must be active (theme.text, not theme.text_disabled).
    let up = snap
        .items
        .iter()
        .find(|it| it.kind == PaintItemKind::ScrollUpGlyph)
        .expect("up arrow");
    let down = snap
        .items
        .iter()
        .find(|it| it.kind == PaintItemKind::ScrollDownGlyph)
        .expect("down arrow");
    assert_eq!(up.text, "▴");
    assert_eq!(up.color, theme.text);
    assert_eq!(down.text, "▾");
    assert_eq!(down.color, theme.text);

    // UTF-8 labels, shortcuts, child "›", and check "✓" are preserved intact.
    assert!(snap
        .items
        .iter()
        .any(|it| it.kind == PaintItemKind::LabelText && it.text.starts_with("曲線 λ")));
    assert!(snap
        .items
        .iter()
        .any(|it| it.kind == PaintItemKind::ShortcutText && it.text == "Ctrl+É"));
    assert!(snap
        .items
        .iter()
        .any(|it| it.kind == PaintItemKind::ChildGlyph && it.text == "›"));
    assert!(snap
        .items
        .iter()
        .any(|it| it.kind == PaintItemKind::CheckedGlyph && it.text == "✓"));

    // Verify DrawList encoding succeeds and produces non-empty validated bytes.
    let dl_bytes = snap.encode_draw_list(800, 220, 0, 0).expect("draw list");
    assert!(!dl_bytes.is_empty());

    // Preserve scroll offset & selected index in existing Popup model.
    assert_eq!(popup.panels[0].offset, 50.0);
    assert_eq!(popup.panels[0].selected, Some(0));
}

#[test]
fn stale_revision_and_error_refusals() {
    let panel = make_single_panel(
        [100.0, 0.0, 300.0, 100.0],
        [100.0, 0.0, 300.0, 100.0],
        vec![[100.0, 20.0, 300.0, 42.0]],
        None,
        0.0,
        0.0,
        None,
        None,
    );
    let rows = vec![RowPresentation {
        label: "A".into(),
        has_action: true,
        ..Default::default()
    }];
    let theme = PopupTheme::default();
    let err = popup_paint_snapshot(
        std::slice::from_ref(&panel),
        &[""],
        &rows,
        [0.0, 0.0, 500.0, 500.0],
        1.0,
        &theme,
        5,
        4,
        1,
    )
    .unwrap_err();
    assert_eq!(err, UiError::StaleRevision);

    let err_nan = popup_paint_snapshot(
        &[panel],
        &[""],
        &rows,
        [0.0, 0.0, f64::NAN, 500.0],
        1.0,
        &theme,
        5,
        5,
        1,
    )
    .unwrap_err();
    assert_eq!(err_nan, UiError::NonFiniteInput);
}

#[test]
fn c_abi_boundary_safety_short_capacity_and_roundtrip() {
    assert_eq!(narwhal_ui_popup_paint_abi(), 1);

    // 1. Null pointers refused with zero writes
    let mut out_rect = [99.0; 4];
    let mut nonempty = 77u32;
    assert_eq!(
        unsafe {
            narwhal_ui_popup_rect_intersect(
                std::ptr::null(),
                out_rect.as_ptr(),
                out_rect.as_mut_ptr(),
                &mut nonempty,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(out_rect, [99.0; 4]);
    assert_eq!(nonempty, 77);

    // 2. Non-finite inputs refused with zero writes
    let nan_a = [f64::NAN, 0.0, 10.0, 10.0];
    let ok_b = [0.0, 0.0, 10.0, 10.0];
    assert_eq!(
        unsafe {
            narwhal_ui_popup_rect_intersect(
                nan_a.as_ptr(),
                ok_b.as_ptr(),
                out_rect.as_mut_ptr(),
                &mut nonempty,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(out_rect, [99.0; 4]);
    assert_eq!(nonempty, 77);

    // 3. Overlapping buffers refused
    let mut overlap_buf = [0.0, 0.0, 10.0, 10.0];
    assert_eq!(
        unsafe {
            narwhal_ui_popup_region_rect(
                overlap_buf.as_ptr(),
                [1.0, 2.0].as_ptr(),
                overlap_buf.as_mut_ptr(),
            )
        },
        STATUS_ERR_ARG
    );

    // 4. Workspace bounds C ABI round-trip
    let ws = [
        NarwhalWorkspaceRegion {
            x: 10.0,
            y: 20.0,
            width: 100.0,
            height: 80.0,
            is_window: 1,
            reserved: 0,
        },
        NarwhalWorkspaceRegion {
            x: 130.0,
            y: 10.0,
            width: 50.0,
            height: 50.0,
            is_window: 1,
            reserved: 0,
        },
    ];
    assert_eq!(
        unsafe {
            narwhal_ui_workspace_bounds(ws.as_ptr(), ws.len(), out_rect.as_mut_ptr(), &mut nonempty)
        },
        STATUS_OK
    );
    assert_eq!(nonempty, 1);
    assert_eq!(out_rect, [10.0, 10.0, 170.0, 90.0]);

    // 5. Snapshot C ABI: sizing query, short-capacity leaves ZERO partial snapshot, valid round-trip
    let theme = PopupTheme::default();
    let req = NarwhalPopupPaintRequest {
        layout_revision: 3,
        expected_layout_revision: 3,
        window_id: 123,
        region_bounds: [0.0, 0.0, 1000.0, 1000.0],
        scale: 1.0,
        chip_radius: theme.chip_radius,
        menu_bg: theme.menu_bg,
        border_strong: theme.border_strong,
        border: theme.border,
        accent: theme.accent,
        text: theme.text,
        text_muted: theme.text_muted,
        text_disabled: theme.text_disabled,
        bar_text_strong: theme.bar_text_strong,
        danger_normal: theme.danger_normal,
        danger_selected: theme.danger_selected,
    };
    let strings = b"WireframeCtrl+W";
    let panel = NarwhalPopupPaintPanel {
        row_start: 0,
        row_count: 1,
        selected: 0,
        rect: [100.0, 0.0, 300.0, 100.0],
        body: [100.0, 0.0, 300.0, 100.0],
        up: [0.0; 4],
        down: [0.0; 4],
        offset: 0.0,
        max_scroll: 0.0,
        title_off: 0,
        title_len: 0,
        flags: 0,
        reserved: 0,
    };
    let row = NarwhalPopupPaintRow {
        rect: [100.0, 20.0, 300.0, 42.0],
        shortcut_width: 20.0,
        label_off: 0,
        label_len: 9,
        shortcut_off: 9,
        shortcut_len: 6,
        flags: ROW_FLAG_ENABLED | ROW_FLAG_HAS_ACTION | ROW_FLAG_CHECKED,
        reserved: 0,
    };

    let mut needed_items = 0usize;
    let mut needed_text = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_popup_paint_snapshot(
                &req,
                std::mem::size_of::<NarwhalPopupPaintRequest>(),
                &panel,
                1,
                &row,
                1,
                strings.as_ptr(),
                strings.len(),
                std::ptr::null_mut(),
                0,
                &mut needed_items,
                std::ptr::null_mut(),
                0,
                &mut needed_text,
            )
        },
        STATUS_ERR_SHORT
    );
    assert_eq!(needed_items, 5); // PanelBg + SelectedRow + Shortcut + Label + Checked
    assert!(needed_text > 0);

    // Short output capacity must leave caller buffers completely untouched!
    let sentinel_item = NarwhalPopupPaintItem {
        kind: 0xDEAD,
        panel_index: 0xBEEF,
        row_index: -99,
        ..Default::default()
    };
    let mut short_items = vec![sentinel_item; needed_items - 1];
    let mut short_text = vec![0xA5u8; needed_text];
    let mut got_items = 0usize;
    let mut got_text = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_popup_paint_snapshot(
                &req,
                std::mem::size_of::<NarwhalPopupPaintRequest>(),
                &panel,
                1,
                &row,
                1,
                strings.as_ptr(),
                strings.len(),
                short_items.as_mut_ptr(),
                short_items.len(),
                &mut got_items,
                short_text.as_mut_ptr(),
                short_text.len(),
                &mut got_text,
            )
        },
        STATUS_ERR_SHORT
    );
    assert_eq!(got_items, needed_items);
    assert_eq!(got_text, needed_text);
    assert!(short_items.iter().all(|it| *it == sentinel_item));
    assert!(short_text.iter().all(|&b| b == 0xA5));

    // Malformed UTF-8 refused
    let bad_utf8 = [0xFFu8, 0xFE, 0xFD, 0xFC, 0xFB, 0xFA, 0xF9, 0xF8, 0xF7];
    let mut full_items = vec![NarwhalPopupPaintItem::default(); needed_items];
    let mut full_text = vec![0u8; needed_text];
    let bad_row = NarwhalPopupPaintRow {
        label_off: 0,
        label_len: 4,
        shortcut_off: 0,
        shortcut_len: 0,
        ..row
    };
    assert_eq!(
        unsafe {
            narwhal_ui_popup_paint_snapshot(
                &req,
                std::mem::size_of::<NarwhalPopupPaintRequest>(),
                &panel,
                1,
                &bad_row,
                1,
                bad_utf8.as_ptr(),
                bad_utf8.len(),
                full_items.as_mut_ptr(),
                full_items.len(),
                &mut got_items,
                full_text.as_mut_ptr(),
                full_text.len(),
                &mut got_text,
            )
        },
        STATUS_ERR_ARG
    );

    // Valid full round-trip
    assert_eq!(
        unsafe {
            narwhal_ui_popup_paint_snapshot(
                &req,
                std::mem::size_of::<NarwhalPopupPaintRequest>(),
                &panel,
                1,
                &row,
                1,
                strings.as_ptr(),
                strings.len(),
                full_items.as_mut_ptr(),
                full_items.len(),
                &mut got_items,
                full_text.as_mut_ptr(),
                full_text.len(),
                &mut got_text,
            )
        },
        STATUS_OK
    );
    assert_eq!(got_items, 5);
    let label_item = full_items
        .iter()
        .find(|it| it.kind == ITEM_KIND_LABEL_TEXT)
        .expect("label");
    assert_eq!(label_item.origin, [128.0, 26.0]);
    assert_eq!(label_item.rect, [128.0, 20.0, 248.0, 42.0]);
    let label_bytes = &full_text
        [label_item.text_off as usize..(label_item.text_off + label_item.text_len) as usize];
    assert_eq!(label_bytes, b"Wireframe");
}
