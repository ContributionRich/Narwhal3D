//! Hand-derived cases for the left tool palette layout. Each input is chosen so a
//! plausible slip (closed instead of half-open, flip not taken, rows off by
//! one, unscaled metric) changes the answer.

use crate::sidebar_layout::*;
use crate::sidebar_layout_ffi::request;
use serde_json::{json, Value};

fn cell(index: i64, r: Rect) -> Cell {
    Cell { index, rect: r }
}

#[test]
fn hit_cells_is_half_open_and_first_match_wins() {
    let cells = [
        cell(3, [0.0, 0.0, 10.0, 10.0]),
        cell(7, [5.0, 0.0, 20.0, 10.0]),
    ];
    assert_eq!(hit_cells(0.0, 0.0, &cells), Some(3));
    assert_eq!(hit_cells(9.999, 9.999, &cells), Some(3)); // overlap: first wins
    assert_eq!(hit_cells(10.0, 5.0, &cells), Some(7)); // right edge excluded from 3
    assert_eq!(hit_cells(20.0, 5.0, &cells), None);
    assert_eq!(hit_cells(5.0, 10.0, &cells), None); // top edge excluded
    assert_eq!(hit_cells(-0.1, 5.0, &cells), None);
}

#[test]
fn sidebar_grid_metrics() {
    assert_eq!(sidebar_columns(112.0, 28.0), 4);
    assert_eq!(sidebar_columns(111.9, 28.0), 3);
    assert_eq!(sidebar_columns(10.0, 28.0), 1);
    assert_eq!(sidebar_columns(-5.0, 28.0), 1);
    assert_eq!(sidebar_columns(100.0, 0.0), 1);
    assert_eq!(sidebar_grid_x(120.0, 4, 28.0), 4.0);
    assert_eq!(sidebar_grid_x(100.0, 4, 28.0), 0.0);
    assert_eq!(sidebar_grid_x(100.0, 0, 28.0), 36.0); // columns clamp to 1
    assert_eq!(sidebar_rows(9, 4), 3);
    assert_eq!(sidebar_rows(8, 4), 2);
    assert_eq!(sidebar_rows(0, 4), 0);
    assert_eq!(sidebar_rows(5, 0), 0);
    assert_eq!(sidebar_height(9, 4, 28.0), 84.0);
}

#[test]
fn sidebar_cells_fill_rows_downward() {
    let cells = sidebar_cells(5, 10.0, 200.0, 4, 28.0);
    assert_eq!(cells.len(), 5);
    assert_eq!(cells[0], cell(0, [10.0, 172.0, 38.0, 200.0]));
    assert_eq!(cells[3], cell(3, [94.0, 172.0, 122.0, 200.0]));
    assert_eq!(cells[4], cell(4, [10.0, 144.0, 38.0, 172.0]));
    assert!(sidebar_cells(-2, 0.0, 0.0, 4, 28.0).is_empty());
}

#[test]
fn flyout_corner_and_action_parts() {
    let c = [0.0, 0.0, 28.0, 28.0];
    // max(5 + 2*2, 12) = 12, inside a 28px cell
    assert_eq!(
        sidebar_flyout_box(&c, 2.0, 5.0, 12.0),
        [16.0, 0.0, 28.0, 12.0]
    );
    // marker plus both pads beats the hot size: max(5 + 2*4, 6) = 13
    assert_eq!(
        sidebar_flyout_box(&c, 4.0, 5.0, 6.0),
        [15.0, 0.0, 28.0, 13.0]
    );
    // clamped by a tiny cell
    assert_eq!(
        sidebar_flyout_box(&[0.0, 0.0, 8.0, 30.0], 2.0, 5.0, 12.0),
        [0.0, 0.0, 8.0, 8.0]
    );
    let cells = [cell(0, c), cell(1, [28.0, 0.0, 56.0, 28.0])];
    let links = [true, false];
    assert_eq!(
        sidebar_action_at(20.0, 5.0, &cells, &links, 2.0, 5.0, 12.0),
        Some((0, Part::Flyout))
    );
    assert_eq!(
        sidebar_action_at(15.9, 5.0, &cells, &links, 2.0, 5.0, 12.0),
        Some((0, Part::Command))
    );
    assert_eq!(
        sidebar_action_at(20.0, 12.0, &cells, &links, 2.0, 5.0, 12.0),
        Some((0, Part::Command))
    );
    // same corner on an unlinked button is the command
    assert_eq!(
        sidebar_action_at(50.0, 5.0, &cells, &links, 2.0, 5.0, 12.0),
        Some((1, Part::Command))
    );
    // an index without a button is no action
    assert_eq!(
        sidebar_action_at(50.0, 5.0, &cells, &[true], 2.0, 5.0, 12.0),
        None
    );
    assert_eq!(
        sidebar_action_at(60.0, 5.0, &cells, &links, 2.0, 5.0, 12.0),
        None
    );
}

#[test]
fn tooltip_box_scales_offsets_and_clamps() {
    assert_eq!(tooltip_box_at(None, &[10.0], 1, [800.0, 600.0], 1.0), None);
    assert_eq!(
        tooltip_box_at(Some([1.0, 1.0]), &[10.0], 0, [800.0, 600.0], 1.0),
        None
    );
    // width 40 + 18 = 58; height 15.6*2 + 10 = 41.2
    let b = tooltip_box_at(Some([100.0, 300.0]), &[40.0, 12.0], 2, [800.0, 600.0], 1.0).unwrap();
    let h = (15.6 * 2.0 + 10.0) * 1.0;
    assert_eq!(b, [114.0, 300.0 - 14.0 - h, 172.0, 300.0 - 14.0 - h + h]);
    // scale 2 doubles the offsets and padding, not the measured text width
    let b = tooltip_box_at(Some([100.0, 300.0]), &[40.0], 1, [800.0, 600.0], 2.0).unwrap();
    assert_eq!(b[0], 128.0);
    assert_eq!(b[2] - b[0], 76.0);
    // right/bottom clamping
    let b = tooltip_box_at(Some([790.0, 5.0]), &[40.0], 1, [800.0, 600.0], 1.0).unwrap();
    assert_eq!((b[0], b[1]), (742.0, 0.0));
}

#[test]
fn sidebar_tooltip_flips_left_and_centres() {
    let c = [0.0, 100.0, 28.0, 128.0];
    // width 50 + 10 = 60, height 14 + 10 = 24, centred on y=114
    assert_eq!(
        sidebar_tooltip_layout(&c, 50.0, [800.0, 600.0], 4.0, 5.0, 14.0),
        [32.0, 102.0, 92.0, 126.0]
    );
    let c = [760.0, 100.0, 788.0, 128.0];
    assert_eq!(
        sidebar_tooltip_layout(&c, 50.0, [800.0, 600.0], 4.0, 5.0, 14.0),
        [696.0, 102.0, 756.0, 126.0]
    );
    // clamped below the window top
    let c = [0.0, 590.0, 28.0, 618.0];
    assert_eq!(
        sidebar_tooltip_layout(&c, 50.0, [800.0, 600.0], 4.0, 5.0, 14.0)[3],
        600.0
    );
}

const M: FlyoutMetrics = FlyoutMetrics {
    columns: 5,
    cell: 32.0,
    gap: 2.0,
    margin: 4.0,
    title_h: 14.0,
    overlap: 0.0,
};

#[test]
fn flyout_layout_rows_and_clamps() {
    // 7 buttons: 2 rows. panel 8 + 160 + 8 = 176 wide, 14 + 8 + 64 + 2 = 88 tall
    let l = flyout_popup_layout([100.0, 500.0], 7, [1600.0, 1000.0], M);
    assert_eq!(l.panel, [100.0, 412.0, 276.0, 500.0]);
    assert_eq!(l.title, [100.0, 486.0, 276.0, 500.0]);
    assert_eq!(l.cells.len(), 7);
    assert_eq!(l.cells[0], cell(0, [104.0, 450.0, 136.0, 482.0]));
    assert_eq!(l.cells[4], cell(4, [240.0, 450.0, 272.0, 482.0]));
    assert_eq!(l.cells[5], cell(5, [104.0, 416.0, 136.0, 448.0]));
    // pushed back inside the window on the right and above the bottom
    let l = flyout_popup_layout([1550.0, 10.0], 7, [1600.0, 1000.0], M);
    assert_eq!(l.panel, [1424.0, 0.0, 1600.0, 88.0]);
    // no buttons: title and margins only
    let l = flyout_popup_layout([0.0, 500.0], 0, [1600.0, 1000.0], M);
    assert_eq!(l.panel[3] - l.panel[1], 22.0);
    assert!(l.cells.is_empty());
}

#[test]
fn json_requests_round_trip_and_reject_malformed() {
    let r = request(
        7,
        &json!({"n": 2, "x0": 0, "y_top": 28, "columns": 4, "cell": 28}),
    )
    .unwrap();
    assert_eq!(
        r,
        json!([[0, 0.0, 0.0, 28.0, 28.0], [1, 28.0, 0.0, 56.0, 28.0]])
    );
    assert_eq!(
        request(
            7,
            &json!({"n": 2, "x0": 0, "y_top": 28, "columns": 0, "cell": 28})
        ),
        Err(2)
    );
    assert_eq!(
        request(
            7,
            &json!({"n": 1_000_000, "x0": 0, "y_top": 0, "columns": 4, "cell": 28})
        ),
        Err(3)
    );
    let r = request(
        9,
        &json!({"x": 20, "y": 5, "cells": [[0, 0, 0, 28, 28]], "links": [true],
                "pad": 2, "mark": 5, "hot": 12}),
    )
    .unwrap();
    assert_eq!(r, json!([0, "flyout"]));
    assert_eq!(
        request(10, &json!({"x": 99, "y": 0, "cells": []})).unwrap(),
        Value::Null
    );
    assert_eq!(
        request(
            0,
            &json!({"pointer": null, "widths": [], "linecount": 1,
                                   "window": [1, 1], "scale": 1})
        )
        .unwrap(),
        Value::Null
    );
    assert_eq!(request(3, &json!({"width": "wide", "cell": 28})), Err(2));
    assert_eq!(request(99, &json!({})), Err(2));
    let r = request(
        2,
        &json!({"anchor": [100, 500], "count": 1, "window": [1600, 1000],
        "columns": 5, "cell": 32, "gap": 2, "margin": 4, "title_h": 14, "overlap": 0}),
    )
    .unwrap();
    assert_eq!(r["cells"], json!([[0, 104.0, 450.0, 136.0, 482.0]]));
}
