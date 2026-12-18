//! The floating completion list (#362): parity with the retired Python overlay
//! (`_completion_overlay_rows`, `_completion_selectable_index`, `_completion_step`,
//! `completion_overlay_at`, frozen in `tests/data/completion_overlay_parity.json`
//! with its provenance) plus independently derived expectations.

use crate::completion::*;
use serde_json::Value;

const WIDTH: f64 = 260.0;

fn params(line_h: f64, x0: f64, y_top: f64, pane_h: f64, highlight: i64) -> CompletionLayoutParams {
    CompletionLayoutParams {
        flags: REQ_CLAMP_HIGHLIGHT,
        anchor_x: x0,
        anchor_y: y_top,
        bounds_x: x0,
        bounds_y: y_top - pane_h,
        bounds_width: WIDTH,
        bounds_height: pane_h,
        scale: 1.0,
        line_h,
        pad_x: 12.0,
        pad_y: 3.0,
        min_width: WIDTH,
        max_width: 0.0,
        max_rows: 12,
        scroll_offset: 0,
        highlighted_index: highlight,
    }
}

fn entries(names: &[Option<String>]) -> Vec<CompletionEntryInput> {
    names
        .iter()
        .map(|n| CompletionEntryInput {
            label_width: 0.0,
            flags: if n.is_some() { COMP_CLICKABLE } else { 0 },
            reserved: 0,
        })
        .collect()
}

fn rows(s: &CompletionSnapshot) -> Vec<&CompletionDrawItem> {
    s.items.iter().filter(|it| it.kind == ITEM_ROW).collect()
}

#[test]
fn overlay_matches_the_retired_python_overlay() {
    let golden: Value =
        serde_json::from_str(include_str!("../tests/data/completion_overlay_parity.json")).unwrap();
    let cases = golden["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 90);
    let mut checks = 0usize;
    for (ci, c) in cases.iter().enumerate() {
        let f = |k: &str| c[k].as_f64().unwrap();
        let (line_h, x0, y_top, pane_h) = (f("line_h"), f("x0"), f("y_top"), f("pane_h"));
        let names: Vec<Option<String>> = c["names"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect();
        let ents = entries(&names);
        let snap = build_snapshot(1, &params(line_h, x0, y_top, pane_h, 0), &ents);
        let want_rows = c["rows"].as_array().unwrap();
        let got = rows(&snap);
        assert_eq!(got.len(), want_rows.len(), "case {ci}: row count");
        for (i, (g, w)) in got.iter().zip(want_rows).enumerate() {
            assert_eq!(g.index, i as i64, "case {ci} row {i}");
            assert_eq!(names[i].as_deref(), w[0].as_str(), "case {ci} row {i} name");
            assert_eq!(g.rect[1], w[1].as_f64().unwrap(), "case {ci} row {i} y");
            assert_eq!(g.rect[3] - g.rect[1], line_h, "case {ci} row {i} band");
            checks += 1;
        }
        for (k, want) in c["highlight"].as_object().unwrap() {
            let i: i64 = k.parse().unwrap();
            let s = build_snapshot(1, &params(line_h, x0, y_top, pane_h, i), &ents);
            assert_eq!(
                s.highlighted_index,
                want.as_i64().unwrap(),
                "case {ci} highlight {i}"
            );
            checks += 1;
        }
        for (k, want) in c["steps"].as_object().unwrap() {
            let i: i64 = k.parse().unwrap();
            let s = build_snapshot(1, &params(line_h, x0, y_top, pane_h, i), &ents);
            let h = s.highlighted_index;
            assert_eq!(
                s.step(h, -1),
                want[0].as_i64().unwrap(),
                "case {ci} up from {i}"
            );
            assert_eq!(
                s.step(h, 1),
                want[1].as_i64().unwrap(),
                "case {ci} down from {i}"
            );
            checks += 2;
        }
        for w in c["hits"].as_array().unwrap() {
            let hit = snap.hit(w[0].as_f64().unwrap(), w[1].as_f64().unwrap());
            let name = (hit.kind == HIT_ROW).then(|| names[hit.index as usize].as_deref().unwrap());
            assert_eq!(name, w[2].as_str(), "case {ci} hit {w}");
            checks += 1;
        }
    }
    assert!(checks > 3000, "{checks}");
}

/// Expected values derived by hand, not replayed: rows `A, B, <divider>, C, D`.
#[test]
fn step_walks_drawn_rows_over_the_divider_and_stops_at_the_ends() {
    let names: Vec<Option<String>> = ["A", "B", "", "C", "D"]
        .iter()
        .map(|n| (!n.is_empty()).then(|| n.to_string()))
        .collect();
    let snap = build_snapshot(1, &params(16.0, 0.0, 400.0, 400.0, 0), &entries(&names));
    assert_eq!(snap.step(0, 1), 1);
    assert_eq!(snap.step(1, 1), 3, "down from B skips the divider");
    assert_eq!(snap.step(3, -1), 1, "up from C skips the divider");
    assert_eq!(snap.step(4, 1), 4, "bottom end stays put");
    assert_eq!(snap.step(0, -1), 0, "top end stays put");
    assert_eq!(snap.step(0, 2), 3, "two steps count only real rows");
    assert_eq!(
        snap.step(2, 1),
        1,
        "a divider start resolves to the highlight first"
    );
    assert_eq!(snap.step(3, 0), 3);
    // Only two rows fit: the walk never reaches an undrawn row.
    let short = build_snapshot(1, &params(16.0, 0.0, 400.0, 32.0, 0), &entries(&names));
    assert_eq!(short.step(1, 1), 1);
    let empty = build_snapshot(1, &params(16.0, 0.0, 400.0, 400.0, 0), &[]);
    assert_eq!(empty.step(0, 1), -1);
}

/// A divider row is drawn but never highlighted: a stored index on it moves forward,
/// and at the end of the list backward (hand-derived).
#[test]
fn highlight_never_rests_on_the_divider() {
    let names: Vec<Option<String>> = vec![Some("A".into()), None, Some("B".into())];
    let ents = entries(&names);
    let at = |i| build_snapshot(1, &params(16.0, 0.0, 400.0, 400.0, i), &ents).highlighted_index;
    assert_eq!(at(1), 2);
    assert_eq!(at(-5), 0);
    assert_eq!(at(99), 2);
    let tail: Vec<Option<String>> = vec![Some("A".into()), None];
    let s = build_snapshot(1, &params(16.0, 0.0, 400.0, 400.0, 1), &entries(&tail));
    assert_eq!(rows(&s).len(), 1, "a trailing divider is trimmed");
    assert_eq!(s.highlighted_index, 0);
}
