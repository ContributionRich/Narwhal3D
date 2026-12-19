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

fn drag_golden() -> Value {
    serde_json::from_str(include_str!("data/gumball_drag_golden.json")).unwrap()
}

fn v2(v: &Value) -> [f64; 2] {
    [v[0].as_f64().unwrap(), v[1].as_f64().unwrap()]
}

fn close_v3(actual: [f64; 3], expected: [f64; 3], what: &str) {
    for k in 0..3 {
        close(actual[k], expected[k], &format!("{what}[{k}]"));
    }
}

fn kind_code(name: &str) -> u32 {
    match name {
        "move" => KIND_MOVE,
        "rotate" => KIND_ROTATE,
        "scale" => KIND_SCALE,
        "origin" => KIND_ORIGIN,
        "plane" => KIND_PLANE,
        "extrude_handle" => KIND_EXTRUDE_HANDLE,
        "menu" => KIND_MENU,
        _ => panic!("unknown kind {name}"),
    }
}

#[test]
fn drag_math_matches_retired_python_golden() {
    let g = drag_golden();

    for case in g["rotate_angle"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let got = rotate_angle(
            v3(&case["origin"]),
            v3(&case["axis_dir"]),
            v3(&case["start_world"]),
            v3(&case["cursor_world"]),
        );
        close(
            got,
            case["expected"].as_f64().unwrap(),
            &format!("rotate_angle/{label}"),
        );
    }

    for case in g["scale_factor"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let got = scale_factor(
            v3(&case["origin"]),
            v3(&case["axis_dir"]),
            v3(&case["start_world"]),
            v3(&case["cursor_world"]),
            case["minimum"].as_f64().unwrap(),
        );
        close(
            got,
            case["expected"].as_f64().unwrap(),
            &format!("scale_factor/{label}"),
        );
    }

    for case in g["scale_from_distance"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let got = scale_from_distance(
            case["start_distance"].as_f64().unwrap(),
            case["travelled"].as_f64().unwrap(),
            case["minimum"].as_f64().unwrap(),
        );
        close(
            got,
            case["expected"].as_f64().unwrap(),
            &format!("scale_from_distance/{label}"),
        );
    }

    for case in g["plane_delta"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let normal = (!case["normal"].is_null()).then(|| v3(&case["normal"]));
        let got = plane_delta(normal, v3(&case["start_world"]), v3(&case["cursor_world"]));
        close_v3(got, v3(&case["expected"]), &format!("plane_delta/{label}"));
    }

    for case in g["move_distance"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let got = move_distance(
            v2(&case["axis_start_2d"]),
            v2(&case["axis_end_2d"]),
            case["axis_world_length"].as_f64().unwrap(),
            v2(&case["mouse_start"]),
            v2(&case["mouse_now"]),
        );
        close(
            got,
            case["expected"].as_f64().unwrap(),
            &format!("move_distance/{label}"),
        );
    }

    for case in g["translation"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let got = translation(v3(&case["axis_dir"]), case["distance"].as_f64().unwrap());
        close_v3(got, v3(&case["expected"]), &format!("translation/{label}"));
    }

    for case in g["snapped_origin_delta"].as_array().unwrap() {
        let got = snapped_origin_delta(v3(&case["widget_origin"]), v3(&case["snap_point"]));
        close_v3(got, v3(&case["expected"]), "snapped_origin_delta");
    }

    for case in g["free_translation"].as_array().unwrap() {
        let got = free_translation(v3(&case["start_world"]), v3(&case["cursor_world"]));
        close_v3(got, v3(&case["expected"]), "free_translation");
    }

    for case in g["project_onto_axis"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let got = project_onto_axis(
            v3(&case["origin"]),
            v3(&case["axis_dir"]),
            v3(&case["point"]),
        );
        match case["expected"].as_f64() {
            Some(want) => close(got.unwrap(), want, &format!("project_onto_axis/{label}")),
            None => assert!(got.is_none(), "project_onto_axis/{label} expected None"),
        }
    }

    for case in g["relocate_drag_delta"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let got = relocate_drag_delta(
            kind_code(case["kind"].as_str().unwrap()),
            Some(v3(&case["axis_dir"])),
            v3(&case["start_world"]),
            v3(&case["cursor_world"]),
        );
        if case["expected"].is_null() {
            assert!(got.is_none(), "relocate_drag_delta/{label} expected None");
        } else {
            close_v3(
                got.unwrap(),
                v3(&case["expected"]),
                &format!("relocate_drag_delta/{label}"),
            );
        }
    }

    for case in g["drag_strength"].as_array().unwrap() {
        let pct = case["percent"].as_f64().unwrap();
        close(
            clamp_drag_strength(pct).unwrap(),
            case["clamped"].as_f64().unwrap(),
            "clamp_drag_strength",
        );
        close(
            apply_drag_strength(&[12.0], Some(pct))[0],
            case["scalar"].as_f64().unwrap(),
            "apply_drag_strength/scalar",
        );
        let got_vec = apply_drag_strength(&[4.0, -8.0, 2.0], Some(pct));
        close_v3(
            [got_vec[0], got_vec[1], got_vec[2]],
            v3(&case["vec3"]),
            "apply_drag_strength/vec3",
        );
    }

    for case in g["shift_rotate_angle"].as_array().unwrap() {
        let got = shift_rotate_angle(
            case["total_rad"].as_f64().unwrap(),
            case["step_deg"].as_f64().unwrap(),
        );
        close(
            got,
            case["expected"].as_f64().unwrap(),
            "shift_rotate_angle",
        );
    }

    for case in g["rotate_frame"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let got = rotate_frame_axes(
            v3(&case["xaxis"]),
            v3(&case["yaxis"]),
            v3(&case["axis_dir"]),
            case["angle"].as_f64().unwrap(),
        );
        let want_rot = case["rotated"].as_bool().unwrap();
        assert_eq!(got.is_some(), want_rot, "rotate_frame/{label}");
        if let Some((x, y)) = got {
            close_v3(
                x,
                v3(&case["out_xaxis"]),
                &format!("rotate_frame/{label}/x"),
            );
            close_v3(
                y,
                v3(&case["out_yaxis"]),
                &format!("rotate_frame/{label}/y"),
            );
        }
    }

    let rel = &g["relocation"];
    close_v3(
        relocated_origin([1.0, 2.0, 3.0], Some([4.0, -1.0, 0.5])),
        v3(&rel["relocated_origin_nonzero"]),
        "relocated_origin_nonzero",
    );
    close_v3(
        relocated_origin([1.0, 2.0, 3.0], Some([0.0, 0.0, 0.0])),
        v3(&rel["relocated_origin_zero"]),
        "relocated_origin_zero",
    );
    close_v3(
        relocate_offset(Some([1.0, -2.0, 3.0]), [0.5, 4.0, -1.0]),
        v3(&rel["relocate_offset_add"]),
        "relocate_offset_add",
    );
    assert_eq!(
        is_relocated(Some([0.0, 1e-9, 0.0])),
        rel["is_relocated_true"].as_bool().unwrap()
    );
    assert_eq!(
        is_relocated(Some([0.0, 1e-13, 0.0])),
        rel["is_relocated_false"].as_bool().unwrap()
    );
    close_v3(
        scale_axis_direction([0.6, -0.8, 0.0]),
        v3(&rel["scale_axis_direction"]),
        "scale_axis_direction",
    );
}

#[test]
fn drag_math_independent_closed_form_witnesses() {
    let pi = std::f64::consts::PI;

    // 1. Rotate angle across the +/-pi seam: +170 deg -> -170 deg around +Z is +20 deg = +pi/9.
    let p170 = [
        170.0_f64.to_radians().cos(),
        170.0_f64.to_radians().sin(),
        0.0,
    ];
    let m170 = [
        (-170.0_f64).to_radians().cos(),
        (-170.0_f64).to_radians().sin(),
        0.0,
    ];
    close(
        rotate_angle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], p170, m170),
        pi / 9.0,
        "seam +170 -> -170",
    );
    close(
        rotate_angle([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], m170, p170),
        -pi / 9.0,
        "seam -170 -> +170",
    );
    // Crossing +/-pi from (-1, +delta, 0) to (-1, -delta, 0) about +Z (relative to +X)
    // and incremental step from (-1, +0.1) to (-1, -0.1) = +2*atan(0.1).
    close(
        rotate_angle(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [-1.0, 0.1, 0.0],
            [-1.0, -0.1, 0.0],
        ),
        2.0 * (0.1_f64).atan(),
        "step across -X seam",
    );
    close(
        rotate_angle(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [-1.0, -0.1, 0.0],
            [-1.0, 0.1, 0.0],
        ),
        -2.0 * (0.1_f64).atan(),
        "reverse step across -X seam",
    );
    // Exact opposite vector gives +pi, and axial offsets are projected out.
    close(
        rotate_angle(
            [1.0, 2.0, 3.0],
            [0.0, 0.0, 5.0],
            [4.0, 2.0, 100.0],
            [-2.0, 2.0, -50.0],
        ),
        pi,
        "exact opposite with axial components",
    );

    // 2. Scale through zero and negative clamps to minimum (never <= 0 or mirroring).
    close(
        scale_factor(
            [1.0, 2.0, 3.0],
            [0.0, 1.0, 0.0],
            [1.0, 6.0, 3.0],
            [1.0, 2.0, 3.0],
            1e-4,
        ),
        1e-4,
        "scale_factor through zero",
    );
    close(
        scale_factor(
            [1.0, 2.0, 3.0],
            [0.0, 1.0, 0.0],
            [1.0, 6.0, 3.0],
            [1.0, -10.0, 3.0],
            1e-4,
        ),
        1e-4,
        "scale_factor negative past origin",
    );
    close(
        scale_factor(
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            1e-4,
        ),
        2.5,
        "scale_factor exact 2.5",
    );
    close(
        scale_from_distance(5.0, -5.0, 1e-4),
        1e-4,
        "scale_from_distance through zero",
    );
    close(
        scale_from_distance(5.0, -12.0, 0.02),
        0.02,
        "scale_from_distance negative custom min",
    );
    close(
        scale_from_distance(0.0, 10.0, 1e-4),
        1.0,
        "scale_from_distance degenerate start",
    );

    // 3. Planar move on an edge-on plane removes all off-plane (normal) travel.
    // Normal n = (1, 2, 2)/3; start = (0,0,0), cursor = (3, 6, 6) = 3 * (1,2,2) is purely normal.
    close_v3(
        plane_delta(Some([1.0, 2.0, 2.0]), [0.0, 0.0, 0.0], [3.0, 6.0, 6.0]),
        [0.0, 0.0, 0.0],
        "pure normal motion on edge-on plane",
    );
    // Start = (1, 0, 0), cursor = (4, 6, 6): d = (3, 6, 6), n = (1,2,2)/3, dot = 9 -> d - 9*n = (0,0,0).
    // With in-plane offset (2, -1, 0): dot((2,-1,0), (1,2,2)/3) = 0, so in-plane survives verbatim.
    close_v3(
        plane_delta(Some([1.0, 2.0, 2.0]), [1.0, 0.0, 0.0], [6.0, 5.0, 6.0]),
        [2.0, -1.0, 0.0],
        "edge-on oblique motion preserves exact in-plane component",
    );

    // 4. Screen-space move_distance and 3D deltas.
    // Axis (0,0)->(30,40) has screen length 50, world length 10. Mouse moves (6, 8) along axis (travel=10) -> 10*10/50 = 2.0.
    close(
        move_distance([0.0, 0.0], [30.0, 40.0], 10.0, [5.0, 5.0], [11.0, 13.0]),
        2.0,
        "move_distance closed form",
    );
    close(
        move_distance([10.0, 10.0], [10.0, 10.0], 10.0, [0.0, 0.0], [50.0, 50.0]),
        0.0,
        "move_distance degenerate screen axis",
    );
    close_v3(
        translation([0.0, 3.0, 4.0], -10.0),
        [0.0, -6.0, -8.0],
        "translation closed form",
    );
    close_v3(
        snapped_origin_delta([1.0, 2.0, 3.0], [4.0, -1.0, 5.5]),
        [3.0, -3.0, 2.5],
        "snapped_origin_delta",
    );
    close_v3(
        free_translation([2.0, -1.0, 0.5], [-1.0, 3.0, 2.5]),
        [-3.0, 4.0, 2.0],
        "free_translation",
    );
    close(
        project_onto_axis([1.0, 1.0, 1.0], [0.0, 0.0, 2.0], [9.0, -5.0, 4.0]).unwrap(),
        3.0,
        "project_onto_axis",
    );
    close_v3(
        relocate_drag_delta(
            KIND_MOVE,
            Some([0.0, 2.0, 0.0]),
            [1.0, 2.0, 3.0],
            [9.0, 7.0, -4.0],
        )
        .unwrap(),
        [0.0, 5.0, 0.0],
        "relocate_drag_delta move",
    );
    assert!(relocate_drag_delta(KIND_ROTATE, Some([0.0, 0.0, 1.0]), [0.0; 3], [1.0; 3]).is_none());
}

#[test]
fn ffi_drag_math_round_trips_and_fails_closed() {
    // 1. Valid round-trips through every C ABI function.
    let mut out3 = [0.0_f64; 3];
    let mut out_x = [0.0_f64; 3];
    let mut out_y = [0.0_f64; 3];
    let mut out_u32 = 0_u32;
    let mut out_f64 = 0.0_f64;

    let origin = [0.0, 0.0, 0.0];
    let axis_z = [0.0, 0.0, 1.0];
    let p170 = [
        170.0_f64.to_radians().cos(),
        170.0_f64.to_radians().sin(),
        0.0,
    ];
    let m170 = [
        (-170.0_f64).to_radians().cos(),
        (-170.0_f64).to_radians().sin(),
        0.0,
    ];
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_rotate_angle(
                origin.as_ptr(),
                axis_z.as_ptr(),
                p170.as_ptr(),
                m170.as_ptr(),
                &mut out_f64,
            )
        },
        STATUS_OK
    );
    close(out_f64, std::f64::consts::PI / 9.0, "ffi rotate_angle seam");

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_scale_axis_direction([1.0, -2.0, 3.0].as_ptr(), out3.as_mut_ptr())
        },
        STATUS_OK
    );
    assert_eq!(out3, [-1.0, 2.0, -3.0]);

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_rotate_frame_axes(
                [1.0, 0.0, 0.0].as_ptr(),
                [0.0, 1.0, 0.0].as_ptr(),
                axis_z.as_ptr(),
                std::f64::consts::FRAC_PI_2,
                out_x.as_mut_ptr(),
                out_y.as_mut_ptr(),
                &mut out_u32,
            )
        },
        STATUS_OK
    );
    assert_eq!(out_u32, 1);
    close_v3(out_x, [0.0, 1.0, 0.0], "ffi rotate_frame x");
    close_v3(out_y, [-1.0, 0.0, 0.0], "ffi rotate_frame y");

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_plane_delta(
                [0.0, 1.0, 0.0].as_ptr(),
                1,
                [1.0, 2.0, 3.0].as_ptr(),
                [4.0, 99.0, 7.0].as_ptr(),
                out3.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    assert_eq!(out3, [3.0, 0.0, 4.0]);

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_move_distance(
                [0.0, 0.0].as_ptr(),
                [50.0, 0.0].as_ptr(),
                10.0,
                [10.0, 20.0].as_ptr(),
                [35.0, 99.0].as_ptr(),
                &mut out_f64,
            )
        },
        STATUS_OK
    );
    close(out_f64, 5.0, "ffi move_distance");

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_translation([0.0, 3.0, 4.0].as_ptr(), 10.0, out3.as_mut_ptr())
        },
        STATUS_OK
    );
    close_v3(out3, [0.0, 6.0, 8.0], "ffi translation");

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_snapped_origin_delta(
                [1.0, 2.0, 3.0].as_ptr(),
                [4.0, 5.0, 6.0].as_ptr(),
                out3.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    assert_eq!(out3, [3.0, 3.0, 3.0]);

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_free_translation(
                [1.0, 2.0, 3.0].as_ptr(),
                [-1.0, 0.0, 4.0].as_ptr(),
                out3.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    assert_eq!(out3, [-2.0, -2.0, 1.0]);

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_scale_factor(
                origin.as_ptr(),
                [1.0, 0.0, 0.0].as_ptr(),
                [2.0, 0.0, 0.0].as_ptr(),
                [-5.0, 0.0, 0.0].as_ptr(),
                1e-4,
                &mut out_f64,
            )
        },
        STATUS_OK
    );
    assert_eq!(out_f64, 1e-4);

    out_f64 = -999.0;
    assert_eq!(
        unsafe { narwhal_ui_gumball_scale_from_distance(10.0, -10.0, 1e-4, &mut out_f64) },
        STATUS_OK
    );
    assert_eq!(out_f64, 1e-4);

    assert_eq!(
        unsafe { narwhal_ui_gumball_clamp_drag_strength(-5.0, 1, &mut out_f64, &mut out_u32) },
        STATUS_OK
    );
    assert_eq!((out_u32, out_f64), (1, 1.0));

    let mut scaled = [0.0_f64; 3];
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_apply_drag_strength(
                [4.0, -8.0, 2.0].as_ptr(),
                3,
                25.0,
                1,
                scaled.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    assert_eq!(scaled, [1.0, -2.0, 0.5]);

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_relocated_origin(
                [1.0, 2.0, 3.0].as_ptr(),
                [4.0, -1.0, 0.5].as_ptr(),
                1,
                out3.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    assert_eq!(out3, [5.0, 1.0, 3.5]);

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_relocate_offset(
                std::ptr::null(),
                0,
                [2.0, 3.0, 4.0].as_ptr(),
                out3.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    assert_eq!(out3, [2.0, 3.0, 4.0]);

    out_u32 = 99;
    assert_eq!(
        unsafe { narwhal_ui_gumball_is_relocated([0.0, 1e-6, 0.0].as_ptr(), 1, &mut out_u32) },
        STATUS_OK
    );
    assert_eq!(out_u32, 1);

    out_f64 = -999.0;
    assert_eq!(
        unsafe { narwhal_ui_gumball_shift_rotate_angle(50.0_f64.to_radians(), 45.0, &mut out_f64) },
        STATUS_OK
    );
    close(out_f64, 45.0_f64.to_radians(), "ffi shift_rotate_angle");

    out_f64 = -999.0;
    out_u32 = 99;
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_project_onto_axis(
                [1.0, 2.0, 3.0].as_ptr(),
                [0.0, 0.0, 1.0].as_ptr(),
                [9.0, 8.0, 7.0].as_ptr(),
                &mut out_f64,
                &mut out_u32,
            )
        },
        STATUS_OK
    );
    assert_eq!((out_u32, out_f64), (1, 4.0));

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_relocate_drag_delta(
                KIND_ROTATE,
                axis_z.as_ptr(),
                1,
                origin.as_ptr(),
                [1.0, 2.0, 3.0].as_ptr(),
                out3.as_mut_ptr(),
                &mut out_u32,
            )
        },
        STATUS_OK
    );
    assert_eq!(out_u32, 0);

    // 2. Fail-closed checks: null, non-finite, overlapping, bad flags/kind -> STATUS_ERR_ARG and no partial write.
    let mut sentinel3 = [42.0_f64; 3];
    let mut sentinel1 = 99.0_f64;
    let mut sentinel_u32 = 77_u32;

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_rotate_angle(
                origin.as_ptr(),
                axis_z.as_ptr(),
                [f64::NAN, 0.0, 0.0].as_ptr(),
                m170.as_ptr(),
                &mut sentinel1,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(sentinel1, 99.0);

    // Overlapping input/output buffer rejected without mutating input.
    let mut overlap_buf = [1.0_f64, 2.0, 3.0];
    assert_eq!(
        unsafe {
            narwhal_ui_gumball_translation(overlap_buf.as_ptr(), 5.0, overlap_buf.as_mut_ptr())
        },
        STATUS_ERR_ARG
    );
    assert_eq!(overlap_buf, [1.0, 2.0, 3.0]);

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_plane_delta(
                std::ptr::null(),
                1,
                origin.as_ptr(),
                axis_z.as_ptr(),
                sentinel3.as_mut_ptr(),
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(sentinel3, [42.0; 3]);

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_relocate_drag_delta(
                99,
                axis_z.as_ptr(),
                1,
                origin.as_ptr(),
                axis_z.as_ptr(),
                sentinel3.as_mut_ptr(),
                &mut sentinel_u32,
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!((sentinel3, sentinel_u32), ([42.0; 3], 77));

    assert_eq!(
        unsafe {
            narwhal_ui_gumball_apply_drag_strength(
                [1.0, 2.0, 3.0].as_ptr(),
                (1 << 20) + 1,
                100.0,
                1,
                sentinel3.as_mut_ptr(),
            )
        },
        STATUS_ERR_ARG
    );
    assert_eq!(sentinel3, [42.0; 3]);
}
