//! Command-bar text selection: inputs chosen so a wrong boundary, clamp or ordering fails.

use crate::cmdbar_select::{word_bounds, SelectState, UNIT_CHAR, UNIT_LINE, UNIT_WORD};
use crate::cmdbar_select_ffi::*;

fn cps(s: &str) -> Vec<u32> {
    s.chars().map(|c| c as u32).collect()
}

const MS: f64 = 400.0;
const SLOP: f32 = 4.0;

#[test]
fn word_bounds_stop_at_punctuation_and_space() {
    let t = cps("Box w=10.5, center");
    assert_eq!(word_bounds(&t, 0), (0, 3)); // "Box"
    assert_eq!(word_bounds(&t, 2), (0, 3));
    assert_eq!(word_bounds(&t, 3), (3, 4)); // the space run
    assert_eq!(word_bounds(&t, 4), (4, 5)); // "w" stops at '='
    assert_eq!(word_bounds(&t, 5), (5, 6)); // '=' alone
    assert_eq!(word_bounds(&t, 6), (6, 8)); // "10" stops at '.'
    assert_eq!(word_bounds(&t, 8), (8, 9)); // '.' alone
    assert_eq!(word_bounds(&t, 10), (10, 11)); // ','
    assert_eq!(word_bounds(&t, 18), (12, 18)); // end-of-text belongs to "center"
    assert_eq!(word_bounds(&t, 99), (12, 18));
    assert_eq!(word_bounds(&t, -5), (0, 3));
    assert_eq!(word_bounds(&[], 0), (0, 0));
    // adjacent punctuation stays one character per unit
    let ops = cps("x:=y");
    assert_eq!(word_bounds(&ops, 1), (1, 2));
    assert_eq!(word_bounds(&ops, 2), (2, 3));
    let snake = cps("a my_var b");
    assert_eq!(word_bounds(&snake, 4), (2, 8));
}

#[test]
fn word_bounds_count_code_points_not_bytes() {
    // "é" and "日本" are multi-byte in UTF-8; columns are code points.
    let t = cps("café 日本語 ok");
    assert_eq!(word_bounds(&t, 1), (0, 4));
    assert_eq!(word_bounds(&t, 6), (5, 8));
    assert_eq!(word_bounds(&t, 10), (9, 11));
    // a lone surrogate is a one-column non-word unit, never a panic
    let s = vec![0x61, 0xD800, 0x62];
    assert_eq!(word_bounds(&s, 1), (1, 2));
}

#[test]
fn click_drag_selects_characters_and_reverses() {
    let t = cps("hello world");
    let mut s = SelectState::default();
    assert_eq!(s.press(&t, 0, 2, 1, 0.0, 10.0, 5.0, MS, SLOP), UNIT_CHAR);
    assert_eq!(s.range(), None); // a bare click selects nothing
    s.drag(&t, 0, 7, 1);
    assert_eq!(s.range(), Some((0, 2, 0, 7)));
    s.drag(&t, 0, 0, 1);
    assert_eq!(s.range(), Some((0, 0, 0, 2)));
    s.release();
    s.drag(&t, 0, 11, 1); // not dragging: ignored
    assert_eq!(s.range(), Some((0, 0, 0, 2)));
}

#[test]
fn drag_beyond_ends_clamps() {
    let t = cps("abc");
    let mut s = SelectState::default();
    s.press(&t, 0, 1, 1, 0.0, 0.0, 0.0, MS, SLOP);
    s.drag(&t, 0, 50, 1);
    assert_eq!(s.range(), Some((0, 1, 0, 3)));
    s.drag(&t, 0, -50, 1);
    assert_eq!(s.range(), Some((0, 0, 0, 1)));
    // multi-row: above the first row is its start, below the last row is its end
    let mut m = SelectState::default();
    m.press(&cps("row one"), 1, 2, 3, 0.0, 0.0, 0.0, MS, SLOP);
    m.drag(&cps("last row"), 7, 3, 3);
    assert_eq!(m.range(), Some((1, 2, 2, 8)));
    m.drag(&cps("first"), -1, 3, 3);
    assert_eq!(m.range(), Some((0, 0, 1, 2)));
}

#[test]
fn double_and_triple_click_units() {
    let t = cps("Circle r=2.5 here");
    let mut s = SelectState::default();
    assert_eq!(s.press(&t, 0, 2, 1, 1000.0, 20.0, 5.0, MS, SLOP), UNIT_CHAR);
    s.release();
    assert_eq!(s.press(&t, 0, 2, 1, 1200.0, 21.0, 5.0, MS, SLOP), UNIT_WORD);
    assert_eq!(s.range(), Some((0, 0, 0, 6)));
    // word-drag extends whole words in both directions
    s.drag(&t, 0, 14, 1);
    assert_eq!(s.range(), Some((0, 0, 0, 17)));
    s.release();
    assert_eq!(s.press(&t, 0, 2, 1, 1350.0, 20.0, 6.0, MS, SLOP), UNIT_LINE);
    assert_eq!(s.range(), Some((0, 0, 0, 17)));
    s.release();
    // a fourth quick click starts over
    assert_eq!(s.press(&t, 0, 2, 1, 1500.0, 20.0, 6.0, MS, SLOP), UNIT_CHAR);
    s.release();
    // too slow, or too far, is a fresh single click
    assert_eq!(s.press(&t, 0, 2, 1, 3000.0, 20.0, 6.0, MS, SLOP), UNIT_CHAR);
    s.release();
    assert_eq!(s.press(&t, 0, 2, 1, 3100.0, 40.0, 6.0, MS, SLOP), UNIT_CHAR);
}

#[test]
fn word_drag_backwards_keeps_the_anchor_word() {
    let t = cps("one two three");
    let mut s = SelectState::default();
    s.press(&t, 0, 5, 1, 0.0, 0.0, 0.0, MS, SLOP);
    s.release();
    s.press(&t, 0, 5, 1, 100.0, 0.0, 0.0, MS, SLOP);
    assert_eq!(s.range(), Some((0, 4, 0, 7)));
    s.drag(&t, 0, 1, 1);
    assert_eq!(s.range(), Some((0, 0, 0, 7)));
}

#[test]
fn row_spans_for_painting_and_copy() {
    let mut s = SelectState::default();
    s.press(&cps("alpha"), 0, 3, 3, 0.0, 0.0, 0.0, MS, SLOP);
    s.drag(&cps("gamma"), 2, 2, 3);
    assert_eq!(s.row_span(0, 5), Some((3, 5)));
    assert_eq!(s.row_span(1, 0), Some((0, 0))); // empty middle row: newline only
    assert_eq!(s.row_span(1, 4), Some((0, 4)));
    assert_eq!(s.row_span(2, 5), Some((0, 2)));
    assert_eq!(s.row_span(3, 5), None);
    s.clear();
    assert_eq!(s.range(), None);
    assert_eq!(s.row_span(0, 5), None);
}

#[test]
fn clear_keeps_click_timing_so_a_double_click_after_clear_is_single() {
    let t = cps("abc");
    let mut s = SelectState::default();
    s.press(&t, 0, 1, 1, 0.0, 0.0, 0.0, MS, SLOP);
    s.clear();
    assert_eq!(s.press(&t, 0, 1, 1, 50.0, 0.0, 0.0, MS, SLOP), UNIT_CHAR);
}

#[test]
fn ffi_round_trip() {
    let t = cps("é1 x");
    let mut st = SelectState::default();
    let mut clicks = 0u32;
    unsafe {
        assert_eq!(narwhal_ui_cmdbar_select_abi(), 1);
        assert_eq!(
            narwhal_ui_cmdbar_select_press(
                &mut st,
                t.as_ptr(),
                t.len(),
                0,
                0,
                1,
                0.0,
                0.0,
                0.0,
                MS,
                SLOP,
                &mut clicks
            ),
            0
        );
        assert_eq!(clicks, 1);
        assert_eq!(
            narwhal_ui_cmdbar_select_drag(&mut st, t.as_ptr(), t.len(), 0, 9, 1),
            0
        );
        let mut r = [0i64; 4];
        let mut has = 0u32;
        assert_eq!(
            narwhal_ui_cmdbar_select_range(&st, r.as_mut_ptr(), &mut has),
            0
        );
        assert_eq!((has, r), (1, [0, 0, 0, 4]));
        let mut span = [0u64; 2];
        assert_eq!(
            narwhal_ui_cmdbar_select_row_span(&st, 0, 4, span.as_mut_ptr(), &mut has),
            0
        );
        assert_eq!((has, span), (1, [0, 4]));
        assert_eq!(narwhal_ui_cmdbar_select_release(&mut st), 0);
        assert_eq!(narwhal_ui_cmdbar_select_clear(&mut st), 0);
        assert_eq!(
            narwhal_ui_cmdbar_select_range(&st, r.as_mut_ptr(), &mut has),
            0
        );
        assert_eq!(has, 0);
        let mut wb = [0u64; 2];
        assert_eq!(
            narwhal_ui_text_word_bounds(t.as_ptr(), t.len(), 1, wb.as_mut_ptr()),
            0
        );
        assert_eq!(wb, [0, 2]);
        assert_eq!(
            narwhal_ui_text_word_bounds(std::ptr::null(), 3, 0, wb.as_mut_ptr()),
            1
        );
        assert_eq!(narwhal_ui_cmdbar_select_release(std::ptr::null_mut()), 1);
    }
}
