//! Parity and contract tests for `ui_right_dock` (A4 #2). The golden boxes were
//! captured from the retired Python `rightpanel.layout` / `display_panel_layout` at
//! 383c7770 with the default metrics recorded in the fixture.

use narwhal_ui_core::ui_right_dock::*;
use serde_json::Value;

fn golden() -> Value {
    serde_json::from_str(include_str!("data/right_dock_golden.json")).unwrap()
}

fn b4(v: &Value) -> Box4 {
    let a = v.as_array().unwrap();
    let off = a.len() - 4; // display tuples carry (kind, value) first
    [0, 1, 2, 3].map(|k| a[off + k].as_f64().unwrap())
}

/// serde_json's default float parser is not correctly rounded, so goldens compare
/// to 1e-9 rather than bit-exactly.
fn same(a: &[Box4], b: &[Box4]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.iter().zip(y).all(|(p, q)| (p - q).abs() <= 1e-9))
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

#[test]
fn dock_layout_matches_retired_python() {
    let g = golden();
    let m = &g["metrics"];
    for case in g["dock"].as_array().unwrap() {
        let t = case["t"].as_f64().unwrap_or(f(&m["title_h"]));
        let lay = dock_layout(
            f(&case["w"]),
            f(&case["h"]),
            t,
            f(&m["strip_w"]),
            f(&m["pitch"]),
            6,
        );
        let r = &case["r"];
        let tag = format!("{case}");
        assert!(same(&[lay.title], &[b4(&r["title"])]), "{tag}");
        assert!(same(&[lay.strip], &[b4(&r["strip"])]), "{tag}");
        assert!(same(&[lay.body], &[b4(&r["body"])]), "{tag}");
        let tabs: Vec<Box4> = r["tabs"].as_array().unwrap().iter().map(b4).collect();
        assert!(same(&lay.tabs, &tabs), "{tag}");
    }
}

#[test]
fn display_layout_matches_retired_python() {
    let g = golden();
    let m = &g["metrics"];
    let metrics = DisplayMetrics {
        pad: f(&m["pad"]),
        label_h: f(&m["label_h"]),
        row_h: f(&m["row_h"]),
        gap: f(&m["gap"]),
    };
    for case in g["display"].as_array().unwrap() {
        let lay = display_layout(
            b4(&case["body"]),
            case["nv"].as_u64().unwrap() as usize,
            case["nm"].as_u64().unwrap() as usize,
            &metrics,
        );
        let r = &case["r"];
        let tag = format!("{}", case["body"]);
        let labels: Vec<Box4> = r["labels"].as_array().unwrap().iter().map(b4).collect();
        assert!(same(&lay.labels, &labels), "{tag} labels");
        for (key, got) in [
            ("scope", &lay.scope),
            ("modes", &lay.modes),
            ("viewports", &lay.viewports),
        ] {
            let want: Vec<Box4> = r[key].as_array().unwrap().iter().map(b4).collect();
            assert!(same(got, &want), "{tag} {key}: {got:?} != {want:?}");
        }
    }
}

#[test]
fn hit_box_is_half_open_unless_closed() {
    let boxes = [[0.0, 0.0, 10.0, 10.0], [0.0, 10.0, 10.0, 20.0]];
    assert_eq!(
        hit_box(5.0, 10.0, &boxes, false),
        Some(1),
        "a shared edge belongs to the upper box"
    );
    assert_eq!(
        hit_box(10.0, 5.0, &boxes, false),
        None,
        "the right edge is outside"
    );
    assert_eq!(
        hit_box(10.0, 5.0, &boxes, true),
        Some(0),
        "closed includes the far edge"
    );
    assert_eq!(
        hit_box(5.0, 10.0, &boxes, true),
        Some(0),
        "closed: the first box wins a shared edge"
    );
    assert_eq!(hit_box(-1.0, 5.0, &boxes, false), None);
    assert_eq!(hit_box(1.0, 1.0, &[], false), None);
}

#[test]
fn ffi_layouts_and_hit_fail_closed() {
    assert_eq!(narwhal_ui_right_dock_abi(), 1);
    let input = NarwhalRightDockLayoutInput {
        width: 280.0,
        height: 400.0,
        title_h: 0.0,
        strip_w: 72.0,
        pitch: 63.0,
        tab_count: 6,
        reserved: 0,
    };
    let mut out = NarwhalRightDockLayout::default();
    assert_eq!(
        unsafe { narwhal_ui_right_dock_layout(&input, &mut out) },
        STATUS_OK
    );
    assert_eq!(out.tab_count, 6);
    assert_eq!(
        out.tabs[5],
        [0.0, 400.0 - 6.0 * 63.0, 72.0, 400.0 - 5.0 * 63.0]
    );
    let before = out;
    let bad = NarwhalRightDockLayoutInput {
        width: f64::NAN,
        ..input
    };
    assert_eq!(
        unsafe { narwhal_ui_right_dock_layout(&bad, &mut out) },
        STATUS_ERR_ARG
    );
    assert_eq!(out, before, "no partial output");
    let flat: Vec<f64> = out.tabs[..6].iter().flatten().copied().collect();
    let mut index = 9i64;
    assert_eq!(
        unsafe { narwhal_ui_right_dock_hit(10.0, 399.0, flat.as_ptr(), 6, 0, &mut index) },
        STATUS_OK
    );
    assert_eq!(index, 0);
    assert_eq!(
        unsafe { narwhal_ui_right_dock_hit(100.0, 399.0, flat.as_ptr(), 6, 0, &mut index) },
        STATUS_OK
    );
    assert_eq!(index, -1);
    assert_eq!(
        unsafe { narwhal_ui_right_dock_hit(f64::NAN, 1.0, flat.as_ptr(), 6, 0, &mut index) },
        STATUS_ERR_ARG
    );
    let d = NarwhalDisplayLayoutInput {
        body: [72.0, 0.0, 280.0, 700.0],
        pad: 11.0,
        label_h: 28.0,
        row_h: 30.0,
        gap: 6.0,
        viewport_count: 4,
        mode_count: 3,
    };
    let (mut rec, mut modes, mut views) = (NarwhalDisplayLayout::default(), [0.0; 12], [0.0; 16]);
    assert_eq!(
        unsafe {
            narwhal_ui_display_panel_layout(&d, &mut rec, modes.as_mut_ptr(), views.as_mut_ptr())
        },
        STATUS_OK
    );
    assert_eq!(
        (rec.scope_count, rec.mode_count, rec.viewport_count),
        (2, 3, 4)
    );
    let lay = display_layout(
        d.body,
        4,
        3,
        &DisplayMetrics {
            pad: 11.0,
            label_h: 28.0,
            row_h: 30.0,
            gap: 6.0,
        },
    );
    assert_eq!(&modes[..4], lay.modes[0].as_slice());
    assert_eq!(&views[12..], lay.viewports[3].as_slice());
    let bad = NarwhalDisplayLayoutInput { row_h: 0.0, ..d };
    assert_eq!(
        unsafe {
            narwhal_ui_display_panel_layout(&bad, &mut rec, modes.as_mut_ptr(), views.as_mut_ptr())
        },
        STATUS_ERR_ARG
    );
}

#[test]
fn display_panel_fits_every_registered_mode_button() {
    // The diagnostic display modes (Diffuse, Chrome, Zebra, Curvature, Min
    // Radius) are registered in pure_core but off by default; when the native
    // host enables them the Display panel must still fit all nine buttons
    // (Wireframe, Shaded, Rendered, Ghosted and the five diagnostics) at the
    // default dock width, wrapping instead of clipping.
    let m = DisplayMetrics {
        pad: 11.0,
        label_h: 28.0,
        row_h: 30.0,
        gap: 6.0,
    };
    let lay = display_layout([72.0, 0.0, 280.0, 700.0], 4, 9, &m);
    assert_eq!(lay.modes.len(), 9);
    assert_eq!(lay.viewports.len(), 4);
    // Two columns at this width, so mode 1 shares mode 0's row and mode 2 wraps.
    assert_eq!(lay.modes[0][1], lay.modes[1][1]);
    assert!(lay.modes[2][1] < lay.modes[0][1]);
    assert!(lay
        .modes
        .iter()
        .chain(lay.viewports.iter())
        .all(|b| b[1] >= 0.0 && b[3] <= 700.0));
}
