//! Parity and contract tests for `ui_gumball_widget` (A4 #1). The golden digest was
//! captured from the retired Python `gumball.build` / `menu_pick_tolerance_px` at
//! 383c7770 (`narwhal3d/gumball.py` sha256 62d1a4b3...80db7a3) on four widgets: world axes, no view;
//! isometric with extrude dots, a rotated frame seen from the top, and proportion overrides.

use narwhal_ui_core::ui_gumball_widget::*;
use serde_json::Value;

const KINDS: [&str; 7] = [
    "move",
    "rotate",
    "scale",
    "origin",
    "plane",
    "extrude_handle",
    "menu",
];

fn golden() -> Value {
    serde_json::from_str(include_str!("data/gumball_widget_golden.json")).unwrap()
}

fn v3(v: &Value) -> [f64; 3] {
    [
        v[0].as_f64().unwrap(),
        v[1].as_f64().unwrap(),
        v[2].as_f64().unwrap(),
    ]
}

fn props(base: &Value, over: &Value) -> Proportions {
    let g = |k: &str| {
        over.get(k)
            .or_else(|| base.get(k))
            .and_then(Value::as_f64)
            .unwrap()
    };
    Proportions {
        arrow_tip: g("arrow_tip"),
        arc_radius: g("arc_radius"),
        head_len: g("head_len"),
        head_half: g("head_half"),
        scale_half: g("scale_half"),
        plane_at: g("plane_at"),
        plane_size: g("plane_size"),
        menu_at: g("menu_at"),
        menu_radius: g("menu_radius"),
        extrude_radius: g("extrude_radius"),
        scale_at: g("scale_at"),
        extrude_at: g("extrude_at"),
        arc_span: g("arc_span"),
        arc_segments: g("arc_segments"),
        origin_half: g("origin_half"),
        menu_segments: g("menu_segments"),
        leader_dash: g("leader_dash"),
    }
}

fn input(case: &Value, base: &Value) -> BuildInput {
    let plane = &case["plane"];
    let (x, y) = (v3(&plane[1]), v3(&plane[2]));
    let z = [
        x[1] * y[2] - x[2] * y[1],
        x[2] * y[0] - x[0] * y[2],
        x[0] * y[1] - x[1] * y[0],
    ];
    BuildInput {
        origin: v3(&case["origin"]),
        axes: [x, y, z],
        size: case["size"].as_f64().unwrap(),
        view_dir: case["view"].as_array().map(|_| v3(&case["view"])),
        plane_angle_deg: case.get("angle").and_then(Value::as_f64).unwrap_or(50.0),
        extrude: case["extrude"].as_bool().unwrap(),
        proportions: props(base, &case["props"]),
    }
}

fn close(a: f64, b: f64, what: &str) {
    assert!(
        (a - b).abs() <= 1e-9 * (1.0 + b.abs()),
        "{what}: {a} != {b}"
    );
}

fn digest(points: &[[f64; 3]], want: &Value, what: &str) {
    let mut sum = [0.0; 3];
    let mut sq = 0.0;
    for p in points {
        for k in 0..3 {
            sum[k] += p[k];
            sq += p[k] * p[k];
        }
    }
    for k in 0..3 {
        close(sum[k], want["sum"][k].as_f64().unwrap(), what);
    }
    close(sq, want["sq"].as_f64().unwrap(), what);
}

#[test]
fn build_matches_retired_python_digest() {
    let g = golden();
    for case in g["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let handles = build(&input(case, &g["proportions"]));
        let want = case["handles"].as_array().unwrap();
        assert_eq!(handles.len(), want.len(), "{name}: handle count");
        for (h, w) in handles.iter().zip(want) {
            let tag = format!("{name}/{}", w["label"]);
            assert_eq!(
                KINDS[h.kind as usize],
                w["kind"].as_str().unwrap(),
                "{tag} kind"
            );
            assert_eq!(
                h.axis as i64,
                w["axis"].as_i64().unwrap_or(-1),
                "{tag} axis"
            );
            assert_eq!(h.label, w["label"].as_str().unwrap());
            for k in 0..4 {
                close(h.color[k], w["color"][k].as_f64().unwrap(), &tag);
            }
            for (field, lines) in [("polylines", &h.polylines), ("hot", &h.hot)] {
                let lens: Vec<u64> = lines.iter().map(|l| l.len() as u64).collect();
                let wl: Vec<u64> = w[field]["lens"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_u64().unwrap())
                    .collect();
                assert_eq!(lens, wl, "{tag} {field} lengths");
                if let Some(first) = lines.first() {
                    let f = v3(&w[field]["first"]);
                    for k in 0..3 {
                        close(first[0][k], f[k], &tag);
                    }
                }
                let pts: Vec<[f64; 3]> = lines.iter().flatten().copied().collect();
                digest(&pts, &w[field], &format!("{tag} {field}"));
            }
            assert_eq!(
                h.solids.len() as u64,
                w["solids"]["n"].as_u64().unwrap(),
                "{tag} solids"
            );
            let pts: Vec<[f64; 3]> = h.solids.iter().flatten().copied().collect();
            digest(&pts, &w["solids"], &format!("{tag} solids"));
        }
    }
}

#[test]
fn menu_tolerance_matches_retired_python() {
    let g = golden();
    let radius = g["proportions"]["menu_radius"].as_f64().unwrap();
    for (size, want) in g["menu_tol"].as_object().unwrap() {
        let size: f64 = size.parse().unwrap();
        close(
            menu_pick_tolerance_px(size, radius, 2.0, 11.0),
            want.as_f64().unwrap(),
            "menu tol",
        );
    }
}

#[test]
fn pick_holds_each_handle_to_its_own_tolerance_and_keeps_earlier_ties() {
    // The menu ball is nearer but outside its own 7 px; the arrow at 9 px wins.
    assert_eq!(
        pick_scored(&[(KIND_MOVE, 9.0), (KIND_MENU, 8.0)], 11.0, 7.0),
        Some(0)
    );
    // Exact tie: the earlier handle (build order) wins.
    assert_eq!(
        pick_scored(&[(KIND_MOVE, 3.0), (KIND_ORIGIN, 3.0)], 11.0, 7.0),
        Some(0)
    );
    assert_eq!(
        pick_scored(&[(KIND_MOVE, 4.0), (KIND_ORIGIN, 3.0)], 11.0, 7.0),
        Some(1)
    );
    assert_eq!(
        pick_scored(&[(KIND_MOVE, f64::INFINITY), (KIND_SCALE, 11.5)], 11.0, 7.0),
        None
    );
    assert_eq!(
        pick_scored(&[(KIND_MENU, 6.0), (KIND_MOVE, 7.0)], 11.0, 7.0),
        Some(0)
    );
}

#[test]
fn shading_drops_back_faces_and_shades_by_facing() {
    let tri = |n: [f64; 3]| [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], n];
    let view = ShadeView {
        perspective: false,
        eye: [0.0; 3],
        view_dir: Some([0.0, 0.0, -1.0]),
        shade_min: 0.55,
    };
    let out = shade(
        &[tri([0.0, 0.0, 1.0]), tri([0.0, 0.0, -1.0])],
        &[[1.0, 0.5, 0.2, 1.0]; 2],
        &view,
    );
    assert_eq!(out.len(), 1, "the back face is dropped");
    assert_eq!(out[0].1, [1.0, 0.5, 0.2, 1.0], "face-on is full brightness");
    let edge = shade(&[tri([0.0, 0.6, 0.8])], &[[1.0, 1.0, 1.0, 0.5]], &view);
    close(edge[0].1[0], 0.55 + 0.45 * 0.8, "oblique shade");
    assert_eq!(edge[0].1[3], 0.5, "alpha is not shaded");
    // Perspective uses the eye-to-centroid ray, not the view direction.
    let persp = ShadeView {
        perspective: true,
        eye: [0.0, 0.0, 10.0],
        view_dir: None,
        shade_min: 0.55,
    };
    assert_eq!(shade(&[tri([0.0, 0.0, 1.0])], &[[1.0; 4]], &persp).len(), 1);
    assert_eq!(
        shade(&[tri([0.0, 0.0, -1.0])], &[[1.0; 4]], &persp).len(),
        0
    );
}

#[test]
fn ffi_build_round_trips_and_fails_closed() {
    let g = golden();
    let case = &g["cases"][1];
    let i = input(case, &g["proportions"]);
    let raw = NarwhalGumballBuildInput {
        origin: i.origin,
        axes: i.axes,
        size: i.size,
        view_dir: i.view_dir.unwrap(),
        has_view_dir: 1,
        extrude: 1,
        plane_angle_deg: i.plane_angle_deg,
        proportions: i.proportions,
    };
    let mut counts = NarwhalGumballCounts::default();
    let empty = NarwhalGumballBuildOutput {
        handles: std::ptr::null_mut(),
        handle_capacity: 0,
        polyline_ends: std::ptr::null_mut(),
        polyline_capacity: 0,
        points: std::ptr::null_mut(),
        point_capacity: 0,
        solids: std::ptr::null_mut(),
        solid_capacity: 0,
    };
    assert_eq!(
        unsafe { narwhal_ui_gumball_build(&raw, &empty, &mut counts) },
        STATUS_ERR_SHORT
    );
    let mut hs = vec![NarwhalGumballHandle::default(); counts.handles as usize];
    let mut ends = vec![0u32; counts.polylines as usize];
    let mut pts = vec![0.0; counts.points as usize * 3];
    let mut sol = vec![0.0; counts.solids as usize * 12];
    let out = NarwhalGumballBuildOutput {
        handles: hs.as_mut_ptr(),
        handle_capacity: hs.len() as u64,
        polyline_ends: ends.as_mut_ptr(),
        polyline_capacity: ends.len() as u64,
        points: pts.as_mut_ptr(),
        point_capacity: counts.points,
        solids: sol.as_mut_ptr(),
        solid_capacity: counts.solids,
    };
    assert_eq!(
        unsafe { narwhal_ui_gumball_build(&raw, &out, &mut counts) },
        STATUS_OK
    );
    let native = build(&i);
    assert_eq!(hs.len(), native.len());
    for (rec, h) in hs.iter().zip(&native) {
        assert_eq!(&rec.label[..rec.label_len as usize], h.label.as_bytes());
        assert_eq!(
            (rec.draw_count as usize, rec.hot_count as usize),
            (h.polylines.len(), h.hot.len())
        );
        let last = (rec.hot_first + rec.hot_count - 1) as usize;
        let end = ends[last] as usize;
        let tail = h.hot.last().unwrap().last().unwrap();
        assert_eq!(&pts[(end - 1) * 3..end * 3], tail.as_slice());
        if rec.solid_count > 0 {
            let s = rec.solid_first as usize * 12;
            assert_eq!(sol[s], h.solids[0][0][0]);
        }
    }
    let mut bad = raw;
    bad.size = f64::NAN;
    let before = hs.clone();
    assert_eq!(
        unsafe { narwhal_ui_gumball_build(&bad, &out, &mut counts) },
        STATUS_ERR_ARG
    );
    assert_eq!(hs, before, "no partial output");
    let mut bad = raw;
    bad.proportions.arc_segments = 1e9;
    assert_eq!(
        unsafe { narwhal_ui_gumball_build(&bad, &out, &mut counts) },
        STATUS_ERR_ARG
    );
    assert_eq!(narwhal_ui_gumball_widget_abi(), 1);
}

#[test]
fn ffi_pick_and_shade_validate_input() {
    let mut index = 99i64;
    let kinds = [KIND_MOVE, KIND_MENU];
    let d = [9.0, 8.0];
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_pick(
                kinds.as_ptr(),
                d.as_ptr(),
                2,
                11.0,
                80.0,
                0.0625,
                2.0,
                11.0,
                &mut index,
            )
        },
        STATUS_OK
    );
    assert_eq!(index, 0);
    let nan = [f64::NAN, 1.0];
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_pick(
                kinds.as_ptr(),
                nan.as_ptr(),
                2,
                11.0,
                80.0,
                0.0625,
                2.0,
                11.0,
                &mut index,
            )
        },
        STATUS_ERR_ARG
    );
    let far = [20.0, 20.0];
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_pick(
                kinds.as_ptr(),
                far.as_ptr(),
                2,
                11.0,
                80.0,
                0.0625,
                2.0,
                11.0,
                &mut index,
            )
        },
        STATUS_OK
    );
    assert_eq!(index, -1);
    let view = NarwhalGumballShadeView {
        perspective: 0,
        has_view_dir: 1,
        eye: [0.0; 3],
        view_dir: [0.0, 0.0, -1.0],
        shade_min: 0.55,
    };
    let tris = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let cols = [1.0, 1.0, 1.0, 1.0];
    let (mut p, mut c, mut n) = ([0.0; 9], [0.0; 4], 0u64);
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_shade(
                tris.as_ptr(),
                cols.as_ptr(),
                1,
                &view,
                p.as_mut_ptr(),
                c.as_mut_ptr(),
                &mut n,
            )
        },
        STATUS_OK
    );
    assert_eq!((n, p[3], c[0]), (1, 1.0, 1.0));
}
