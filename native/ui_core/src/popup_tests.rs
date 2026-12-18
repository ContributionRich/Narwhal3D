use crate::popup::*;
use crate::popup_ffi::*;
use std::cell::RefCell;
thread_local! { static METRICS: RefCell<Vec<(i64,u32)>> = const { RefCell::new(vec![]) }; }
unsafe extern "C" fn measure(id: i64, kind: u32, _size: f64, out: *mut f64) -> u32 {
    METRICS.with(|m| m.borrow_mut().push((id, kind)));
    out.write(if id < 0 { 11.0 } else { 35.0 });
    0
}
fn popup(count: usize, scale: f64) -> Popup {
    let mut p = Popup::new(1000.0, 800.0, scale);
    p.open(
        vec![Row::default(); count],
        count,
        (120.0, 650.0),
        true,
        measure,
    )
    .unwrap();
    p
}
fn point(p: &Popup, i: usize) -> (f64, f64) {
    let r = p.panels[0].rows[i];
    ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0)
}
#[test]
fn popup_fractional_layout() {
    let p = popup(2, 0.85);
    assert!(p.panels[0].up.is_none());
    assert!(p.panels[0].max_scroll < 1e-6);
    assert!((p.panels[0].rect[3] - (650.0 - 3.0 * 0.85)).abs() < 1e-9);
    let mut p = popup(80, 1.0);
    p.event("END", 1, 0.0, 0.0, measure).unwrap();
    let r = p.panels[0].rows[79];
    assert!(r[1] >= p.panels[0].body[1] - 1e-8);
    assert!(p.panels[0].offset > 0.0);
    for (w, h) in [(1.0, 1.0), (10.0, 10.0), (160.0, 120.0)] {
        p.resize(w, h);
        let r = p.panels[0].rect;
        assert!(r[0] >= 0.0 && r[1] >= 0.0 && r[2] <= w && r[3] <= h);
    }
}
#[test]
fn popup_release_and_resize_guards() {
    for key in [
        "LEFTMOUSE",
        "RIGHTMOUSE",
        "MIDDLEMOUSE",
        "BUTTON4MOUSE",
        "BUTTON7MOUSE",
        "PEN",
        "ERASER",
    ] {
        let mut p = popup(2, 1.0);
        assert!(p.event(key, 1, 0.0, 0.0, measure).unwrap().consumed);
        assert!(p.panels.is_empty());
        assert!(p.event(key, 2, 0.0, 0.0, measure).unwrap().consumed);
        assert!(!p.event(key, 2, 0.0, 0.0, measure).unwrap().consumed);
    }
    let mut p = popup(2, 1.0);
    let (x, y) = point(&p, 0);
    assert!(p
        .event("LEFTMOUSE", 2, x, y, measure)
        .unwrap()
        .action
        .is_none());
    p.event("LEFTMOUSE", 1, x, y, measure).unwrap();
    p.resize(900.0, 800.0);
    assert!(p
        .event("LEFTMOUSE", 2, x, y, measure)
        .unwrap()
        .action
        .is_none());
    p.event("LEFTMOUSE", 1, x, y, measure).unwrap();
    assert_eq!(
        p.event("LEFTMOUSE", 2, x, y, measure).unwrap().action,
        Some(0)
    );
    assert!(p.panels.is_empty());
}
#[test]
fn popup_lazy_submenu_measurement() {
    METRICS.with(|m| m.borrow_mut().clear());
    let rows = vec![
        Row {
            child_start: 1,
            child_count: 1,
            separator: 0,
        },
        Row::default(),
    ];
    assert!(validate_rows(&rows, 1));
    let mut p = Popup::new(300.0, 400.0, 1.0);
    p.open(rows, 1, (270.0, 350.0), true, measure).unwrap();
    METRICS.with(|m| assert_eq!(*m.borrow(), vec![(-1, 0), (0, 0), (0, 1)]));
    p.event("HOME", 1, 0.0, 0.0, measure).unwrap();
    p.event("RIGHT_ARROW", 1, 0.0, 0.0, measure).unwrap();
    assert_eq!(p.panels.len(), 2);
    assert_eq!(p.panels[1].selected, Some(0));
    assert!(p.panels[1].rect[0] <= p.panels[0].rect[0]);
    METRICS.with(|m| {
        assert_eq!(
            *m.borrow(),
            vec![(-1, 0), (0, 0), (0, 1), (-2, 0), (1, 0), (1, 1)]
        )
    });
    p.event("LEFT_ARROW", 1, 0.0, 0.0, measure).unwrap();
    assert_eq!(p.panels.len(), 1);
}
unsafe fn apply(handle: u64, r: Request, rows: &[Row], key: &str, out: &mut Reply) -> u32 {
    narwhal_popup_apply(
        handle,
        &r,
        std::mem::size_of::<Request>(),
        key.as_ptr(),
        key.len(),
        rows.as_ptr(),
        rows.len(),
        Some(measure),
        out,
        std::mem::size_of::<Reply>(),
    )
}
#[test]
fn popup_abi_lifetime_bounds_and_editor_unchanged() {
    unsafe {
        assert_eq!(crate::narwhal_editor_abi(), 1);
        assert_eq!(std::mem::size_of::<crate::State>(), 88);
        assert_eq!(narwhal_popup_abi(), 1);
        assert_eq!(std::mem::size_of::<Reply>(), 48);
        let mut out = Reply::default();
        assert_eq!(
            apply(
                0,
                Request {
                    x: 1000.0,
                    y: 800.0,
                    scale: 1.0,
                    ..Default::default()
                },
                &[],
                "",
                &mut out
            ),
            0
        );
        let h = out.handle;
        let open = Request {
            op: 1,
            x: 120.0,
            y: 650.0,
            root_count: 2,
            title: 1,
            ..Default::default()
        };
        let rows = [Row::default(); 2];
        assert_eq!(
            narwhal_popup_apply(
                h,
                &open,
                std::mem::size_of::<Request>(),
                std::ptr::null(),
                0,
                rows.as_ptr(),
                2,
                Some(measure),
                &mut out,
                47
            ),
            1
        );
        assert_eq!(apply(h, open, &rows, "", &mut out), 0);
        assert_eq!(out.panels, 1);
        let revision = out.revision;
        let mut panel = PanelState::default();
        assert_eq!(
            narwhal_popup_panel(
                h,
                revision - 1,
                0,
                &mut panel,
                std::mem::size_of::<PanelState>()
            ),
            2
        );
        assert_eq!(
            narwhal_popup_panel(
                h,
                revision,
                0,
                &mut panel,
                std::mem::size_of::<PanelState>()
            ),
            0
        );
        assert_eq!(
            apply(
                h,
                Request {
                    op: 2,
                    value: 1,
                    ..Default::default()
                },
                &[],
                "ESC",
                &mut out
            ),
            0
        );
        assert_eq!(out.panels, 0);
        assert_eq!(apply(h, open, &rows, "", &mut out), 0);
        assert_eq!(out.handle, h);
        assert_eq!(
            apply(
                h,
                Request {
                    op: 4,
                    ..Default::default()
                },
                &[],
                "",
                &mut out
            ),
            0
        );
        assert_eq!(
            apply(
                h,
                Request {
                    op: 2,
                    value: 2,
                    ..Default::default()
                },
                &[],
                "ESC",
                &mut out
            ),
            0
        );
        assert_eq!(out.consumed, 1);
        assert_eq!(narwhal_popup_destroy(h), 0);
        assert_eq!(narwhal_popup_destroy(h), 2);
        assert_eq!(apply(h, open, &rows, "", &mut out), 2);
        let bad = [Row {
            child_start: 0,
            child_count: 1,
            separator: 0,
        }];
        assert!(!validate_rows(&bad, 1));
    }
}
/// The painter caches on `layout_revision`: every relayout (open, resize) must
/// advance it, and an unchanged size must not.
#[test]
fn popup_layout_revision_advances_on_every_relayout() {
    let mut p = popup(2, 1.0);
    let opened = p.layout_revision;
    assert!(opened > 1);
    p.resize(900.0, 700.0);
    assert!(p.layout_revision > opened);
    let resized = p.layout_revision;
    p.resize(900.0, 700.0);
    assert_eq!(p.layout_revision, resized);
    p.layout();
    assert!(p.layout_revision > resized);
}

fn ops(list: &[u8]) -> Vec<u32> {
    let records = crate::draw_list::validate(list)
        .expect("valid draw list")
        .records;
    let mut out = Vec::new();
    for i in 0..records {
        let at = crate::draw_list::HEADER_BYTES + i * crate::draw_list::RECORD_BYTES;
        out.push(u32::from_le_bytes([
            list[at],
            list[at + 1],
            list[at + 2],
            list[at + 3],
        ]));
    }
    out
}

unsafe fn present(h: u64, revision: u64, labels: &[&str]) -> u32 {
    use crate::ui_popup_paint_workspace_snapshot as paint;
    let mut strings = Vec::new();
    let rows: Vec<paint::NarwhalPopupPaintRow> = labels
        .iter()
        .map(|l| {
            let off = strings.len() as u32;
            strings.extend_from_slice(l.as_bytes());
            paint::NarwhalPopupPaintRow {
                label_off: off,
                label_len: l.len() as u32,
                flags: paint::ROW_FLAG_ENABLED | paint::ROW_FLAG_HAS_ACTION,
                ..Default::default()
            }
        })
        .collect();
    narwhal_popup_present(
        h,
        revision,
        b"Menu".as_ptr(),
        4,
        rows.as_ptr(),
        rows.len(),
        strings.as_ptr(),
        strings.len(),
    )
}

unsafe fn window_list(h: u64, revision: u64) -> Result<Vec<u8>, u32> {
    let theme = PopupThemeAbi {
        chip_radius: 4.0,
        menu_bg: [0.1, 0.1, 0.1, 1.0],
        border_strong: [0.5, 0.5, 0.5, 1.0],
        text: [1.0; 4],
        ..Default::default()
    };
    let size = std::mem::size_of::<PopupThemeAbi>();
    let mut needed = 0usize;
    let rc = narwhal_popup_draw_list(
        h,
        revision,
        &theme,
        size,
        1000,
        800,
        1,
        0,
        std::ptr::null_mut(),
        0,
        &mut needed,
    );
    if rc == 0 && needed == 0 {
        return Ok(Vec::new());
    }
    if rc != 3 {
        return Err(rc);
    }
    let mut out = vec![0u8; needed];
    let mut small = 0usize;
    // A short buffer is refused untouched.
    let mut short = vec![7u8; needed - 1];
    assert_eq!(
        narwhal_popup_draw_list(
            h,
            revision,
            &theme,
            size,
            1000,
            800,
            1,
            0,
            short.as_mut_ptr(),
            short.len(),
            &mut small,
        ),
        3
    );
    assert!(short.iter().all(|&b| b == 7));
    match narwhal_popup_draw_list(
        h,
        revision,
        &theme,
        size,
        1000,
        800,
        1,
        0,
        out.as_mut_ptr(),
        out.len(),
        &mut needed,
    ) {
        0 => Ok(out),
        rc => Err(rc),
    }
}

#[test]
fn popup_window_draw_list_is_painted_from_rust_state() {
    use crate::draw_list::{OP_BLEND, OP_RECT, OP_TEXT, OP_TEXT_CLIP, OP_TRIS};
    unsafe {
        let mut out = Reply::default();
        let create = Request {
            x: 1000.0,
            y: 800.0,
            scale: 1.0,
            ..Default::default()
        };
        assert_eq!(apply(0, create, &[], "", &mut out), 0);
        let h = out.handle;
        let open = Request {
            op: 1,
            x: 120.0,
            y: 650.0,
            root_count: 2,
            title: 1,
            ..Default::default()
        };
        assert_eq!(apply(h, open, &[Row::default(); 2], "", &mut out), 0);
        // Unpresented: refused as stale, never painted with no labels.
        assert_eq!(window_list(h, out.revision), Err(2));
        // Wrong row count: refused.
        assert_eq!(present(h, out.revision, &["A"]), 2);
        assert_eq!(present(h, out.revision, &["Alpha", "Beta"]), 0);
        let list = window_list(h, out.revision).unwrap();
        assert!(list.windows(5).any(|w| w == b"Alpha"));
        let ops = ops(&list);
        // Alpha blend; panel = border fan then the inset fill fan; then the title and
        // two labels, each behind its own clip; blend restored.
        assert_eq!(ops[..3], [OP_BLEND, OP_TRIS, OP_TRIS]);
        assert_eq!(*ops.last().unwrap(), OP_BLEND);
        assert_eq!(ops.iter().filter(|&&o| o == OP_TEXT).count(), 3);
        assert_eq!(ops.iter().filter(|&&o| o == OP_TEXT_CLIP).count(), 3);
        assert!(!ops.contains(&OP_RECT));
        // Hover selects row 0: the selection is a rect under its label.
        let p = crate::popup_ffi::tests_panel_row(h, out.revision);
        let mv = Request {
            op: 2,
            value: 0,
            x: p.0,
            y: p.1,
            ..Default::default()
        };
        assert_eq!(apply(h, mv, &[], "MOUSEMOVE", &mut out), 0);
        let hovered = ops_of(window_list(h, out.revision).unwrap());
        assert_eq!(hovered.iter().filter(|&&o| o == OP_RECT).count(), 1);
        // A reopen forgets the old labels even with the same row count.
        assert_eq!(apply(h, open, &[Row::default(); 2], "", &mut out), 0);
        assert_eq!(window_list(h, out.revision), Err(2));
        assert_eq!(present(h, out.revision, &["Gamma", "Delta"]), 0);
        let list = window_list(h, out.revision).unwrap();
        assert!(!list.windows(5).any(|w| w == b"Alpha"));
        // Closed: nothing to paint.
        let close = Request {
            op: 4,
            ..Default::default()
        };
        assert_eq!(apply(h, close, &[], "", &mut out), 0);
        assert_eq!(window_list(h, out.revision), Ok(Vec::new()));
        assert_eq!(narwhal_popup_destroy(h), 0);
        assert_eq!(window_list(h, out.revision), Err(2));
    }
}

fn ops_of(list: Vec<u8>) -> Vec<u32> {
    ops(&list)
}

#[test]
fn popup_round_rect_matches_the_host_fan() {
    use crate::ui_popup_paint_workspace_snapshot::round_rect_tris;
    // Square corners: two triangles.
    assert_eq!(round_rect_tris([0.0, 0.0, 10.0, 4.0], 0.0).len(), 12);
    // 4 corners x 7 outline points, one fan triangle each.
    let t = round_rect_tris([0.0, 0.0, 10.0, 4.0], 3.0);
    assert_eq!(t.len(), 28 * 6);
    // The radius is clamped to half the short side: every vertex stays inside.
    assert!(t
        .chunks(2)
        .all(|p| (0.0..=10.0).contains(&p[0]) && (0.0..=4.0).contains(&p[1])));
    // First fan triangle: centre, then the top-right corner's first outline point.
    assert_eq!(t[..4], [5.0, 2.0, 10.0, 2.0]);
}

#[test]
fn popup_encoding_matches_the_recorded_host_sequence() {
    use crate::draw_list::DrawList;
    use crate::ui_popup_paint_workspace_snapshot::*;
    let item = |kind, rect, text: &str| PaintItem {
        kind,
        panel_index: 0,
        row_index: None,
        rect,
        origin: [10.0, 12.5],
        font_size: if kind == PaintItemKind::PanelBg {
            2.0
        } else {
            12.0
        },
        radius: if kind == PaintItemKind::PanelBg {
            5.0
        } else {
            0.0
        },
        color: [0.1, 0.2, 0.3, 1.0],
        border_color: [0.9, 0.8, 0.7, 1.0],
        text: text.to_owned(),
    };
    let a = [0.0, 0.0, 100.0, 50.0];
    let b = [0.0, 20.0, 100.0, 40.0];
    let snap = PopupPaintSnapshot {
        layout_revision: 1,
        window_id: 0,
        region_bounds: [0.0, 0.0, 200.0, 100.0],
        origin: [0.0, 0.0],
        scale: 1.0,
        items: vec![
            item(PaintItemKind::PanelBg, a, ""),
            item(PaintItemKind::ShortcutText, b, "Ctrl+N"),
            item(PaintItemKind::ChildGlyph, b, "›"),
            item(PaintItemKind::LabelText, [5.0, 5.0, 6.0, 6.0], ""),
            item(PaintItemKind::LabelText, a, "New"),
            item(PaintItemKind::SelectedRow, b, ""),
        ],
    };
    let mut want = DrawList::new(200, 100, 1).unwrap();
    want.blend(true).unwrap();
    want.tris(&round_rect_tris(a, 5.0), [0.9, 0.8, 0.7, 1.0])
        .unwrap();
    want.tris(
        &round_rect_tris([2.0, 2.0, 98.0, 48.0], 3.0),
        [0.1, 0.2, 0.3, 1.0],
    )
    .unwrap();
    want.text_clip(0, true, b).unwrap(); // once for both runs sharing a rectangle
    want.text(10.0, 12.5, 12.0, 0, [0.1, 0.2, 0.3, 1.0], b"Ctrl+N")
        .unwrap();
    want.text(10.0, 12.5, 12.0, 0, [0.1, 0.2, 0.3, 1.0], "›".as_bytes())
        .unwrap();
    want.text_clip(0, true, a).unwrap(); // an empty run records nothing
    want.text(10.0, 12.5, 12.0, 0, [0.1, 0.2, 0.3, 1.0], b"New")
        .unwrap();
    want.rect(b, [0.1, 0.2, 0.3, 1.0]).unwrap();
    want.blend(true).unwrap();
    assert_eq!(
        snap.encode_draw_list(200, 100, 1, 0).unwrap(),
        want.finish().unwrap()
    );
}
