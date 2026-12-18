//! Command-bar painter (R4): publication, painted sequence and hit tests.
use crate::cmdbar_paint::*;
use crate::draw_list::{validate, OP_BLEND, OP_IMAGE, OP_RECT, OP_TEXT, OP_TRIS};
use crate::layout_algorithm::LayoutError;

/// 7 px per code point at size 13, proportional to the size.
struct Fake;
impl Measure for Fake {
    fn width(&mut self, _: u32, size: f64, text: &[u32]) -> Result<f64, LayoutError> {
        Ok(text.len() as f64 * 7.0 * size / 13.0)
    }
}

fn theme_json() -> String {
    let c = "[0.5,0.25,0.125,1.0]";
    let colours = [
        "bg",
        "box_bg",
        "box_border",
        "focus",
        "history",
        "text",
        "accent",
        "accent_soft",
        "input",
        "cursor",
        "tab_bg",
        "bar_border",
        "bar_border_soft",
        "tab_active_bg",
        "tab_hover_bg",
        "tab_text",
        "tab_active_text",
    ];
    let mut parts: Vec<String> = colours.iter().map(|k| format!("\"{k}\":{c}")).collect();
    for (k, v) in [
        ("scale", 1.0),
        ("font_size", 13.0),
        ("input_font", 14.0),
        ("margin", 5.0),
        ("radius", 6.0),
        ("option_band_h", 16.0),
        ("strip_h", 78.0),
        ("tab_pad", 5.0),
        ("button_w", 80.0),
        ("gap", 3.0),
        ("pad_x", 7.0),
        ("chip_radius", 4.0),
        ("icon_px", 26.0),
        ("label_size", 11.0),
        ("sep_x0", 0.5),
        ("sep_x1", 1.5),
        ("inset8", 8.0),
        ("icon_drop", 10.0),
    ] {
        parts.push(format!("\"{k}\":{v}"));
    }
    parts.push("\"font_id\":0".into());
    parts.push("\"icon_flags\":3".into());
    format!("{{{}}}", parts.join(","))
}

fn state(extra: &str) -> State {
    let json = format!("{{\"measure\":1,\"theme\":{}{extra}}}", theme_json());
    apply(&State::default(), json.as_bytes()).expect("publication")
}

fn ops(bytes: &[u8]) -> Vec<u32> {
    let n = validate(bytes).expect("valid list").records;
    (0..n)
        .map(|i| u32::from_le_bytes(bytes[32 + 48 * i..36 + 48 * i].try_into().unwrap()))
        .collect()
}

#[test]
fn publication_is_validated_before_anything_changes() {
    let s = state(",\"history\":[\"a\",\"b\"]");
    assert_eq!(s.history, ["a", "b"]);
    for bad in [
        "{\"history\":[1]}",
        "{\"unknown\":1}",
        "{\"history\":[\"x\"],\"theme\":{}}",
        "{\"tabs\":{\"names\":[\"A\"],\"icons\":[],\"active\":null}}",
        "{\"input\":{\"text\":\"x\",\"caret\":0,\"selection\":[1],\"active\":true}}",
        "[]",
    ] {
        assert_eq!(
            apply(&s, bad.as_bytes()),
            Err(PublishError::Malformed),
            "{bad}"
        );
    }
    let s2 = apply(&s, b"{\"hovered_option\":\"Mode\",\"tab_scroll\":12.5}").unwrap();
    assert_eq!(
        (s2.hovered_option.as_deref(), s2.tab_scroll, &s2.history),
        (Some("Mode"), 12.5, &s.history)
    );
}

#[test]
fn idle_bar_paints_background_box_prompt_and_caret() {
    let s = state(",\"input\":{\"text\":\"\",\"caret\":0,\"selection\":null,\"active\":true}");
    let (bytes, painted) = paint(&s, 800, 92, &mut Fake, &Painted::default()).unwrap();
    // blend, background, framed box (border + fill), "Command: ", caret, final blend.
    let o = ops(&bytes);
    assert_eq!(o.first(), Some(&OP_BLEND));
    assert_eq!(o[1], OP_RECT);
    assert_eq!(o.iter().filter(|&&k| k == OP_TRIS).count(), 2);
    assert_eq!(o.iter().filter(|&&k| k == OP_TEXT).count(), 1, "{o:?}");
    assert_eq!(o.last(), Some(&OP_BLEND));
    assert!(painted.cmdbar.0 != 0 && painted.option_boxes.is_empty());
    // No tab row: a short region (78 + 20 > 92).
    assert_eq!(painted.toolbar, (0, 0));
}

#[test]
fn tab_row_options_selection_and_hits() {
    let s = state(concat!(
        ",\"tabs\":{\"names\":[\"Standard\",\"Curve\",\"Solid\"],\"icons\":[3,0,4],\"active\":\"Curve\"}",
        ",\"hovered_tab\":\"Solid\"",
        ",\"prompt\":[[\"Start point \",null],[\"(\",null],[\"Mode\",\"Mode\"],[\")\",null]]",
        ",\"active_modes\":[\"Mode\"],\"hovered_option\":null",
        ",\"history\":[\"one\",\"two\"]",
        ",\"input\":{\"text\":\"abcdef\",\"caret\":4,\"selection\":[4,1],\"active\":true}"
    ));
    let (bytes, painted) = paint(&s, 1200, 190, &mut Fake, &Painted::default()).unwrap();
    let o = ops(&bytes);
    assert_eq!(
        o.iter().filter(|&&k| k == OP_IMAGE).count(),
        2,
        "two tabs have icons"
    );
    // Icons carry the theme's IMAGE flags (the record's second word).
    let flags: Vec<u32> = (0..o.len())
        .filter(|i| o[*i] == OP_IMAGE)
        .map(|i| u32::from_le_bytes(bytes[36 + 48 * i..40 + 48 * i].try_into().unwrap()))
        .collect();
    assert_eq!(flags, [3, 3]);
    // active chip + hovered chip + console border + console fill
    assert_eq!(o.iter().filter(|&&k| k == OP_TRIS).count(), 4);
    assert_eq!(painted.tab_boxes.len(), 3);
    assert_eq!(painted.option_boxes.len(), 1);
    assert_eq!(painted.option_names, ["Mode"]);
    let prompt: String = painted.prompt.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(prompt, "Start point (Mode)");
    assert!(painted.prompt.iter().all(|p| p.3 > p.1));
    // A selection is a blend followed by its rect.
    assert!(o.windows(2).filter(|w| w == &[OP_BLEND, OP_RECT]).count() >= 1);

    let (name, x0, x1) = painted.option_boxes[0].clone();
    assert_eq!(name, "Mode");
    let y = painted.prompt_y + 4.0;
    assert_eq!(hit(&painted, (x0 + x1) / 2.0, y), (PAINT_HIT_OPTION, 0));
    let (tab, t0, t1) = painted.tab_boxes[2].clone();
    assert_eq!(tab, "Solid");
    assert_eq!(
        hit(&painted, (t0 + t1) / 2.0, 190.0 - 39.0),
        (PAINT_HIT_TAB, 2)
    );
    assert_eq!(hit(&painted, 1199.0, 1.0).0, PAINT_HIT_NONE);

    // Repaint reuses the same layout handles with a new revision.
    let (_, again) = paint(&s, 1200, 190, &mut Fake, &painted).unwrap();
    assert_eq!(again.cmdbar.0, painted.cmdbar.0);
    assert_eq!(again.cmdbar.1, painted.cmdbar.1 + 1);
    assert_eq!(again.serial, painted.serial + 1);
}

#[test]
fn band_regions_and_unready_state_paint_nothing() {
    let req = crate::host_hooks::RegionPaintRequest {
        width: 114,
        height: 862,
        ..Default::default()
    };
    assert!(region_painter(&req).is_none());
    assert!(paint(&State::default(), 800, 92, &mut Fake, &Painted::default()).is_err());
}

#[test]
fn rounded_rect_matches_the_fan_shape() {
    let tris = round_rect_tris(0.0, 0.0, 40.0, 20.0, 6.0);
    assert_eq!(tris.len(), 28 * 3 * 2);
    assert_eq!(&tris[..2], &[20.0, 10.0]);
    assert_eq!(&tris[2..4], &[40.0, 14.0]);
    assert_eq!(round_rect_tris(0.0, 0.0, 4.0, 4.0, 0.0).len(), 12);
}

// ---- #1028 text selection on the painted bar (ported from the application painter) ----
use crate::cmdbar_paint_select::{self as sel, WHICH_HISTORY, WHICH_INPUT, WHICH_NONE};

fn selection_bar() -> (State, Painted) {
    let s = state(concat!(
        ",\"history\":[\"first line\",\"alpha beta gamma\"]",
        ",\"input\":{\"text\":\"Line one\",\"caret\":8,\"selection\":null,\"active\":true}"
    ));
    let (_, painted) = paint(&s, 800, 92, &mut Fake, &Painted::default()).unwrap();
    (s, painted)
}

/// Region x of the boundary before `col` of history row `row` (7 px per code point).
fn col_x(p: &Painted, row: i64, col: i64) -> f64 {
    let r = p.history_rows.iter().find(|(i, _)| *i == row).unwrap().1;
    r[0].round() + 7.0 * col as f64
}

fn row_y(p: &Painted, row: i64) -> f64 {
    let r = p.history_rows.iter().find(|(i, _)| *i == row).unwrap().1;
    (r[1] + r[3]) / 2.0
}

#[test]
fn painted_rows_and_input_rect_are_recorded() {
    let (_, p) = selection_bar();
    assert_eq!(
        p.history_rows.iter().map(|r| r.0).collect::<Vec<_>>(),
        [1],
        "the newest row is painted"
    );
    assert!(p.input_rect.is_some());
}

#[test]
fn drag_selects_and_copies_the_dragged_history_span() {
    let (mut s, p) = selection_bar();
    let y = row_y(&p, 1);
    let mut t = s.text_select;
    let (w, c) = sel::press(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 0) + 1.0, y, 0.0).unwrap();
    assert_eq!((w, c), (WHICH_HISTORY, 1));
    for col in [3, 7, 10] {
        assert_eq!(
            sel::drag(&s, &p, &mut t, &mut Fake, col_x(&p, 1, col), y).unwrap(),
            WHICH_HISTORY
        );
    }
    assert_eq!(sel::release(&mut t), WHICH_HISTORY);
    assert_eq!(t.drag, WHICH_NONE, "release ends the drag");
    assert_eq!(sel::history_copy_text(&s, &t), "alpha beta");
    // No live drag: moves change nothing.
    assert_eq!(
        sel::drag(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 2), y).unwrap(),
        WHICH_NONE
    );
    assert_eq!(sel::history_copy_text(&s, &t), "alpha beta");

    // The painter draws the highlight (blend + rect) under the row's text.
    s.text_select = t;
    let (with, _) = paint(&s, 800, 92, &mut Fake, &p).unwrap();
    s.text_select = Default::default();
    let (without, _) = paint(&s, 800, 92, &mut Fake, &p).unwrap();
    let pairs = |b: &[u8]| {
        ops(b)
            .windows(2)
            .filter(|w| w == &[OP_BLEND, OP_RECT])
            .count()
    };
    assert_eq!(pairs(&with), pairs(&without) + 1);
}

#[test]
fn drag_past_the_row_clamps_to_its_end_and_a_click_clears() {
    let (s, p) = selection_bar();
    let y = row_y(&p, 1);
    let r = p.history_rows[0].1;
    let mut t = s.text_select;
    sel::press(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 6), y, 0.0).unwrap();
    sel::drag(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 8), y).unwrap();
    // Below the bottom painted row (smaller y) clamps to the row's end.
    sel::drag(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 8), r[1] - 60.0).unwrap();
    sel::release(&mut t);
    assert_eq!(sel::history_copy_text(&s, &t), "beta gamma");
    // Above the top painted row clamps to its start.
    sel::press(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 6), y, 5000.0).unwrap();
    sel::drag(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 8), r[3] + 60.0).unwrap();
    assert_eq!(sel::history_copy_text(&s, &t), "alpha ");
    sel::release(&mut t);
    // A single click (well after the last press) leaves nothing to copy.
    sel::press(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 3), y, 9000.0).unwrap();
    sel::release(&mut t);
    assert_eq!(sel::history_copy_text(&s, &t), "");
    // A press off every text drops the selection and starts nothing.
    sel::press(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 0), y, 9500.0).unwrap();
    sel::drag(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 5), y).unwrap();
    sel::release(&mut t);
    assert_eq!(sel::history_copy_text(&s, &t), "alpha");
    assert_eq!(
        sel::press(&s, &p, &mut t, &mut Fake, 799.0, 1.0, 20000.0).unwrap(),
        (WHICH_NONE, 0)
    );
    assert_eq!(
        (sel::history_copy_text(&s, &t), t.drag),
        (String::new(), WHICH_NONE)
    );
}

#[test]
fn double_click_selects_a_word_and_triple_click_the_row() {
    let (s, p) = selection_bar();
    let y = row_y(&p, 1);
    let x = col_x(&p, 1, 8); // inside "beta"
    let mut t = s.text_select;
    let mut now = 1000.0;
    for want in [1, 2] {
        let (_, c) = sel::press(&s, &p, &mut t, &mut Fake, x, y, now).unwrap();
        assert_eq!(c, want);
        sel::release(&mut t);
        now += 60.0;
    }
    assert_eq!(sel::history_copy_text(&s, &t), "beta");
    let (_, c) = sel::press(&s, &p, &mut t, &mut Fake, x + 1.0, y, now).unwrap();
    sel::release(&mut t);
    assert_eq!(
        (c, sel::history_copy_text(&s, &t).as_str()),
        (3, "alpha beta gamma")
    );
    // Presses spaced beyond the multi-click interval never count up.
    let mut fresh = Default::default();
    for k in 0..3 {
        let (_, c) = sel::press(
            &s,
            &p,
            &mut fresh,
            &mut Fake,
            x,
            y,
            50_000.0 + 1000.0 * k as f64,
        )
        .unwrap();
        assert_eq!(c, 1);
        sel::release(&mut fresh);
    }
}

#[test]
fn input_line_press_and_drag_select_in_the_field_and_clear_the_history() {
    let (s, p) = selection_bar();
    let r = p.input_rect.unwrap();
    let (y, x0) = ((r[1] + r[3]) / 2.0, r[0].round());
    let mut t = s.text_select;
    // A history selection first.
    sel::press(
        &s,
        &p,
        &mut t,
        &mut Fake,
        col_x(&p, 1, 0),
        row_y(&p, 1),
        0.0,
    )
    .unwrap();
    sel::drag(&s, &p, &mut t, &mut Fake, col_x(&p, 1, 5), row_y(&p, 1)).unwrap();
    sel::release(&mut t);
    assert_eq!(sel::history_copy_text(&s, &t), "alpha");
    // Input font 14: 7.538 px per code point; press at column 1, drag to column 4.
    let w = 7.0 * 14.0 / 13.0;
    let (which, _) = sel::press(&s, &p, &mut t, &mut Fake, x0 + w, y, 3000.0).unwrap();
    assert_eq!(which, WHICH_INPUT);
    assert_eq!(
        sel::history_copy_text(&s, &t),
        "",
        "the history selection is cleared"
    );
    assert_eq!(sel::input_range(&t), (None, 1));
    sel::drag(&s, &p, &mut t, &mut Fake, x0 + 4.0 * w, y + 200.0).unwrap();
    assert_eq!(sel::input_range(&t), (Some((1, 4)), 4));
    assert_eq!(sel::release(&mut t), WHICH_INPUT);
    // Clearing while keeping the input leaves its range alone.
    assert!(!sel::clear(&mut t, WHICH_INPUT));
    assert!(sel::clear(&mut t, WHICH_NONE));
    assert_eq!(sel::input_range(&t).0, None);
}
