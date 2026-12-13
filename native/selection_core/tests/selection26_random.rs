//! Replay of the 10 frozen selection corpora under `data/`, captured from the
//! deterministic random batches of `spike/test_rust_selection_core.py`
//! (CPython seed 0x4E415257).
//!
//! Each corpus stores, per row, the original inputs and the original expected
//! outputs recorded against the C ABI. Every test below calls the same
//! `narwhal_selection_core` export the original Python wrapper used and
//! compares the result against the stored expectation. All values are compared
//! bit-exactly except the nearest-point distance of
//! `narwhal_nearest_projected_point_f64`, which keeps the original 1e-12
//! tolerance.
//!
//! The corpora (total 2500 rows):
//!   selection26_screen500      500 screen-space segment/rect crossing batches
//!   selection26_world250       250 projected world-segment/rect crossing
//!                              batches (800x600), with evidence flags
//!   selection26_curves100      100 projected curve batches (800x600) with
//!                              per-curve statuses
//!   selection26_near250        250 nearest projected polyline queries
//!                              (1920x1080): segment, parameter, distance
//!   selection26_clip250        250 grouped clip-space batches (800x600) mapped
//!                              to screen boxes
//!   selection26_worldboxes250  250 grouped world-space batches (800x600)
//!                              mapped to screen boxes
//!   selection26_aabb250        250 AABB batches (1920x1080) mapped to screen
//!                              rects, with unbounded/behind flags
//!   selection26_poly250        250 grouped screen polylines: nearest index
//!                              and distance
//!   selection26_point200       200 display-point batches (800x600):
//!                              projection, nearest point (1e-12 tolerance),
//!                              point/rect query
//!   selection26_snap200        200 projected snap batches (800x600): indices
//!                              and distances within radius

#[path = "support/selection26_fixture.rs"]
mod selection26_fixture;

use selection26_fixture::Value;

const PERSPECTIVE: [f64; 16] = [
    1.2, 0.1, 0.0, 0.2, 0.0, 1.1, 0.1, -0.1, 0.0, 0.0, 1.0, 0.0, 0.15, -0.05, 0.2, 1.0,
];

fn parse_rows(data: &[u8], expected_rows: usize) -> Vec<Value> {
    let top = selection26_fixture::parse(data);
    let count = top.get("count").as_i128().unwrap() as usize;
    let rows = top.get("rows").as_array().unwrap().to_vec();
    assert_eq!(
        count,
        rows.len(),
        "stored count field ({}) != rows length ({})",
        count,
        rows.len()
    );
    assert_eq!(
        rows.len(),
        expected_rows,
        "corpus row count {} != expected {}",
        rows.len(),
        expected_rows
    );
    rows
}

fn to_f64s(v: &Value) -> Vec<f64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect()
}
fn to_u64s(v: &Value) -> Vec<u64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_i128().unwrap() as u64)
        .collect()
}
fn to_u8s(v: &Value) -> Vec<u8> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_i128().unwrap() as u8)
        .collect()
}
fn is_null(v: &Value) -> bool {
    matches!(v, Value::Null)
}

// ---------------------------------------------------------------------------
// screen500: narwhal_any_screen_segment_crosses_rect_f64
// ---------------------------------------------------------------------------
#[test]
fn replay_screen500() {
    let data = include_bytes!("data/selection26_screen500.bin");
    let rows = parse_rows(data, 500);
    for (i, row) in rows.iter().enumerate() {
        let seg_arrays = row.get("segments").as_array().unwrap();
        let flat: Vec<f64> = seg_arrays
            .iter()
            .flat_map(|seg| seg.as_array().unwrap().iter())
            .flat_map(|p| p.as_array().unwrap().iter())
            .map(|v| v.as_f64().unwrap())
            .collect();
        let rect = to_f64s(row.get("rect"));
        let expected_any = row.get("any").as_bool().unwrap();
        let code = unsafe {
            narwhal_selection_core::narwhal_any_screen_segment_crosses_rect_f64(
                flat.as_ptr(),
                seg_arrays.len(),
                rect.as_ptr(),
            )
        };
        assert!(
            (code == 0) || (code == 1),
            "row{}: unexpected code {}",
            i,
            code
        );
        assert_eq!(
            code != 0,
            expected_any,
            "row{}: any mismatch (got code={} expected={})",
            i,
            code,
            expected_any
        );
    }
}

// ---------------------------------------------------------------------------
// world250: narwhal_any_projected_segment_crosses_rect_f32
//           + narwhal_projected_segments_rect_query_f32
// ---------------------------------------------------------------------------
#[test]
fn replay_world250() {
    let data = include_bytes!("data/selection26_world250.bin");
    let rows = parse_rows(data, 250);
    for (i, row) in rows.iter().enumerate() {
        let seg_arrays = row.get("segments").as_array().unwrap();
        let flat: Vec<f32> = seg_arrays
            .iter()
            .flat_map(|seg| seg.as_array().unwrap().iter())
            .flat_map(|p| p.as_array().unwrap().iter())
            .map(|v| v.as_f64().unwrap() as f32)
            .collect();
        let rect = to_f64s(row.get("rect"));
        let expected_any = row.get("any").as_bool().unwrap();
        let expected_ev = row.get("has_evidence").as_bool().unwrap();

        let code = unsafe {
            narwhal_selection_core::narwhal_any_projected_segment_crosses_rect_f32(
                PERSPECTIVE.as_ptr(),
                flat.as_ptr(),
                seg_arrays.len(),
                800.0,
                600.0,
                rect.as_ptr(),
            )
        };
        assert_eq!(
            code != 0,
            expected_any,
            "row{}: any mismatch (code={} expected={})",
            i,
            code,
            expected_any
        );

        let mut ev: u8 = 255;
        let q = unsafe {
            narwhal_selection_core::narwhal_projected_segments_rect_query_f32(
                PERSPECTIVE.as_ptr(),
                flat.as_ptr(),
                seg_arrays.len(),
                800.0,
                600.0,
                rect.as_ptr(),
                &mut ev,
            )
        };
        assert_eq!(
            q as i32, expected_any as i32,
            "row{}: query code mismatch",
            i
        );
        assert_eq!(ev != 0, expected_ev, "row{}: evidence mismatch", i);
    }
}

// ---------------------------------------------------------------------------
// curves100: narwhal_projected_curves_rect_query_f32
// ---------------------------------------------------------------------------
#[test]
fn replay_curves100() {
    let data = include_bytes!("data/selection26_curves100.bin");
    let rows = parse_rows(data, 100);
    for (i, row) in rows.iter().enumerate() {
        let curves = row.get("curves").as_array().unwrap();
        let mut flat: Vec<f32> = Vec::new();
        let mut seg_total = 0u64;
        let mut offsets: Vec<u64> = vec![0];
        for curve in curves {
            let segs = curve.as_array().unwrap();
            seg_total += segs.len() as u64;
            for seg in segs {
                for pt in seg.as_array().unwrap() {
                    for v in pt.as_array().unwrap() {
                        flat.push(v.as_f64().unwrap() as f32);
                    }
                }
            }
            offsets.push(seg_total);
        }
        let rect = to_f64s(row.get("rect"));
        let statuses_exp = row.get("statuses").as_array().unwrap();
        let curve_count = curves.len();
        let mut statuses = vec![0u8; curve_count];
        let code = unsafe {
            narwhal_selection_core::narwhal_projected_curves_rect_query_f32(
                PERSPECTIVE.as_ptr(),
                flat.as_ptr(),
                seg_total as usize,
                offsets.as_ptr(),
                curve_count,
                800.0,
                600.0,
                rect.as_ptr(),
                statuses.as_mut_ptr(),
            )
        };
        assert_eq!(code, 0, "row{}: code {}", i, code);
        for j in 0..curve_count {
            let e = statuses_exp[j].as_i128().unwrap() as u8;
            assert_eq!(
                statuses[j], e,
                "row{} curve{}: status got {} expected {}",
                i, j, statuses[j], e
            );
        }
    }
}

// ---------------------------------------------------------------------------
// near250: narwhal_nearest_projected_polylines_f64
// ---------------------------------------------------------------------------
#[test]
fn replay_near250() {
    let data = include_bytes!("data/selection26_near250.bin");
    let rows = parse_rows(data, 250);
    for (i, row) in rows.iter().enumerate() {
        let matrix = to_f64s(row.get("matrix"));
        let polys = row.get("polylines").as_array().unwrap();
        let mut flat: Vec<f64> = Vec::new();
        let mut pt_total = 0u64;
        let mut offsets: Vec<u64> = vec![0];
        for p in polys {
            let pts = p.as_array().unwrap();
            pt_total += pts.len() as u64;
            for pt in pts {
                for v in pt.as_array().unwrap() {
                    flat.push(v.as_f64().unwrap());
                }
            }
            offsets.push(pt_total);
        }
        let mouse = to_f64s(row.get("mouse"));
        let expected = row.get("rows").as_array().unwrap();
        let curve_count = polys.len();

        let mut seg_out = vec![0u64; curve_count];
        let mut par_out = vec![0.0f64; curve_count];
        let mut dis_out = vec![0.0f64; curve_count];
        let mut valid_out = vec![0u8; curve_count];
        let code = unsafe {
            narwhal_selection_core::narwhal_nearest_projected_polylines_f64(
                matrix.as_ptr(),
                flat.as_ptr(),
                pt_total as usize,
                offsets.as_ptr(),
                curve_count,
                1920.0,
                1080.0,
                mouse.as_ptr(),
                seg_out.as_mut_ptr(),
                par_out.as_mut_ptr(),
                dis_out.as_mut_ptr(),
                valid_out.as_mut_ptr(),
            )
        };
        assert_eq!(code, 0, "row{}: code {}", i, code);
        for j in 0..curve_count {
            if is_null(&expected[j]) {
                assert_eq!(
                    valid_out[j], 0,
                    "row{} curve{}: expected null, got valid",
                    i, j
                );
            } else {
                let e = expected[j].as_array().unwrap();
                assert_eq!(
                    valid_out[j], 1,
                    "row{} curve{}: expected valid, got null",
                    i, j
                );
                assert_eq!(
                    seg_out[j],
                    e[0].as_i128().unwrap() as u64,
                    "row{} curve{}: segment",
                    i,
                    j
                );
                assert_eq!(
                    par_out[j],
                    e[1].as_f64().unwrap(),
                    "row{} curve{}: parameter",
                    i,
                    j
                );
                assert_eq!(
                    dis_out[j],
                    e[2].as_f64().unwrap(),
                    "row{} curve{}: distance",
                    i,
                    j
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// clip250: narwhal_screen_boxes_from_clip_f64
// ---------------------------------------------------------------------------
#[test]
fn replay_clip250() {
    let data = include_bytes!("data/selection26_clip250.bin");
    let rows = parse_rows(data, 250);
    for (i, row) in rows.iter().enumerate() {
        let clip = row.get("clip").as_array().unwrap();
        let flat: Vec<f64> = clip
            .iter()
            .flat_map(|p| p.as_array().unwrap().iter())
            .map(|v| v.as_f64().unwrap())
            .collect();
        let point_count = clip.len();
        let offsets = to_u64s(row.get("offsets"));
        let flags = to_u8s(row.get("point_flags"));
        let object_count = flags.len();
        let mut boxes = vec![0.0f64; object_count * 4];
        let mut valid = vec![0u8; object_count];
        let code = unsafe {
            narwhal_selection_core::narwhal_screen_boxes_from_clip_f64(
                flat.as_ptr(),
                point_count,
                offsets.as_ptr(),
                object_count,
                flags.as_ptr(),
                800.0,
                600.0,
                boxes.as_mut_ptr(),
                valid.as_mut_ptr(),
            )
        };
        assert_eq!(code, 0, "row{}: code {}", i, code);
        let exp = row.get("boxes").as_array().unwrap();
        for j in 0..object_count {
            if is_null(&exp[j]) {
                assert_eq!(valid[j], 0, "row{} box{}: expected null, got valid", i, j);
            } else {
                let e = exp[j].as_array().unwrap();
                assert_eq!(valid[j], 1, "row{} box{}: expected valid, got null", i, j);
                for k in 0..4 {
                    assert_eq!(
                        boxes[j * 4 + k],
                        e[k].as_f64().unwrap(),
                        "row{} box{}[{}]",
                        i,
                        j,
                        k
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// worldboxes250: narwhal_screen_boxes_from_world_f64
// ---------------------------------------------------------------------------
#[test]
fn replay_worldboxes250() {
    let data = include_bytes!("data/selection26_worldboxes250.bin");
    let rows = parse_rows(data, 250);
    for (i, row) in rows.iter().enumerate() {
        let matrix = to_f64s(row.get("matrix"));
        let points = row.get("points").as_array().unwrap();
        let flat: Vec<f64> = points
            .iter()
            .flat_map(|p| p.as_array().unwrap().iter())
            .map(|v| v.as_f64().unwrap())
            .collect();
        let point_count = points.len();
        let offsets = to_u64s(row.get("offsets"));
        let flags = to_u8s(row.get("flags"));
        let object_count = flags.len();
        let mut boxes = vec![0.0f64; object_count * 4];
        let mut valid = vec![0u8; object_count];
        let code = unsafe {
            narwhal_selection_core::narwhal_screen_boxes_from_world_f64(
                matrix.as_ptr(),
                flat.as_ptr(),
                point_count,
                offsets.as_ptr(),
                object_count,
                flags.as_ptr(),
                800.0,
                600.0,
                boxes.as_mut_ptr(),
                valid.as_mut_ptr(),
            )
        };
        assert_eq!(code, 0, "row{}: code {}", i, code);
        let exp = row.get("boxes").as_array().unwrap();
        for j in 0..object_count {
            if is_null(&exp[j]) {
                assert_eq!(valid[j], 0, "row{} box{}: expected null, got valid", i, j);
            } else {
                let e = exp[j].as_array().unwrap();
                assert_eq!(valid[j], 1, "row{} box{}: expected valid, got null", i, j);
                for k in 0..4 {
                    assert_eq!(
                        boxes[j * 4 + k],
                        e[k].as_f64().unwrap(),
                        "row{} box{}[{}]",
                        i,
                        j,
                        k
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// aabb250: narwhal_screen_rects_from_aabbs_f64
// ---------------------------------------------------------------------------
#[test]
fn replay_aabb250() {
    let data = include_bytes!("data/selection26_aabb250.bin");
    let rows = parse_rows(data, 250);
    for (i, row) in rows.iter().enumerate() {
        let matrix = to_f64s(row.get("matrix"));
        let lower = row.get("lower").as_array().unwrap();
        let upper = row.get("upper").as_array().unwrap();
        let box_count = lower.len();
        let lower_flat: Vec<f64> = lower
            .iter()
            .flat_map(|p| p.as_array().unwrap().iter())
            .map(|v| v.as_f64().unwrap())
            .collect();
        let upper_flat: Vec<f64> = upper
            .iter()
            .flat_map(|p| p.as_array().unwrap().iter())
            .map(|v| v.as_f64().unwrap())
            .collect();
        let mut rects = vec![0.0f64; box_count * 4];
        let mut unb = vec![0u8; box_count];
        let mut behind = vec![0u8; box_count];
        let code = unsafe {
            narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
                matrix.as_ptr(),
                lower_flat.as_ptr(),
                upper_flat.as_ptr(),
                box_count,
                1920.0,
                1080.0,
                rects.as_mut_ptr(),
                unb.as_mut_ptr(),
                behind.as_mut_ptr(),
            )
        };
        assert_eq!(code, 0, "row{}: code {}", i, code);
        let expected = row.get("rows").as_array().unwrap();
        for j in 0..box_count {
            let e = expected[j].as_array().unwrap();
            let rect = e[0].as_array().unwrap();
            for k in 0..4 {
                assert_eq!(
                    rects[j * 4 + k],
                    rect[k].as_f64().unwrap(),
                    "row{} box{}[{}]",
                    i,
                    j,
                    k
                );
            }
            assert_eq!(
                unb[j],
                e[1].as_i128().unwrap() as u8,
                "row{} box{}: unbounded",
                i,
                j
            );
            assert_eq!(
                behind[j],
                e[2].as_i128().unwrap() as u8,
                "row{} box{}: behind",
                i,
                j
            );
        }
    }
}

// ---------------------------------------------------------------------------
// point200: narwhal_project_display_points_f64
//           + narwhal_nearest_projected_point_f64
//           + narwhal_projected_points_rect_query_f64
// ---------------------------------------------------------------------------
#[test]
fn replay_point200() {
    let data = include_bytes!("data/selection26_point200.bin");
    let rows = parse_rows(data, 200);
    for (i, row) in rows.iter().enumerate() {
        let points = row.get("points").as_array().unwrap();
        let flat: Vec<f64> = points
            .iter()
            .flat_map(|p| p.as_array().unwrap().iter())
            .map(|v| v.as_f64().unwrap())
            .collect();
        let count = points.len();
        let cursor = to_f64s(row.get("cursor"));
        let limit = row.get("limit").as_f64().unwrap();
        let projected = row.get("projected").as_array().unwrap();
        let exp_index = row.get("index").as_i128().unwrap();
        let exp_distance = row.get("distance").as_f64().unwrap();
        let rect = to_f64s(row.get("rect"));
        let inside = row.get("inside").as_array().unwrap();

        // display projection (mixed precision f32 cast)
        let mut disp_xy = vec![0.0f64; count * 2];
        let mut disp_vis = vec![0u8; count];
        let dcode = unsafe {
            narwhal_selection_core::narwhal_project_display_points_f64(
                PERSPECTIVE.as_ptr(),
                flat.as_ptr(),
                count,
                800.0,
                600.0,
                disp_xy.as_mut_ptr(),
                disp_vis.as_mut_ptr(),
            )
        };
        assert_eq!(dcode, 0, "row{}: display code {}", i, dcode);
        for j in 0..count {
            if is_null(&projected[j]) {
                assert_eq!(
                    disp_vis[j], 0,
                    "row{} pt{}: expected null, got visible",
                    i, j
                );
            } else {
                let e = projected[j].as_array().unwrap();
                assert_eq!(
                    disp_vis[j], 1,
                    "row{} pt{}: expected visible, got null",
                    i, j
                );
                assert_eq!(disp_xy[j * 2], e[0].as_f64().unwrap(), "row{} pt{} x", i, j);
                assert_eq!(
                    disp_xy[j * 2 + 1],
                    e[1].as_f64().unwrap(),
                    "row{} pt{} y",
                    i,
                    j
                );
            }
        }

        // nearest point (tolerance 1e-12, matching original Python)
        let mut np_idx = u64::MAX;
        let mut np_dis = f64::INFINITY;
        let ncode = unsafe {
            narwhal_selection_core::narwhal_nearest_projected_point_f64(
                PERSPECTIVE.as_ptr(),
                flat.as_ptr(),
                count,
                800.0,
                600.0,
                cursor.as_ptr(),
                limit,
                &mut np_idx,
                &mut np_dis,
            )
        };
        let miss = exp_index == i128::from(u64::MAX);
        if miss {
            assert_eq!(ncode, 0, "row{}: nearest code (expected 0)", i);
            assert_eq!(np_idx, u64::MAX, "row{}: nearest idx", i);
            assert!(np_dis.is_infinite(), "row{}: nearest dis should be inf", i);
        } else {
            assert_eq!(ncode, 1, "row{}: nearest code (expected 1)", i);
            assert_eq!(np_idx, exp_index as u64, "row{}: nearest idx", i);
            assert!(
                (np_dis - exp_distance).abs() < 1e-12,
                "row{}: nearest dist {} vs {} (tol 1e-12)",
                i,
                np_dis,
                exp_distance
            );
        }

        // inside rect
        let mut inside_out = vec![0u8; count];
        let rcode = unsafe {
            narwhal_selection_core::narwhal_projected_points_rect_query_f64(
                PERSPECTIVE.as_ptr(),
                flat.as_ptr(),
                count,
                800.0,
                600.0,
                rect.as_ptr(),
                inside_out.as_mut_ptr(),
            )
        };
        assert_eq!(rcode, 0, "row{}: rect code {}", i, rcode);
        for j in 0..count {
            assert_eq!(
                inside_out[j],
                inside[j].as_i128().unwrap() as u8,
                "row{} pt{}: inside",
                i,
                j
            );
        }
    }
}

// ---------------------------------------------------------------------------
// poly250: narwhal_nearest_screen_polyline_f64
// ---------------------------------------------------------------------------
#[test]
fn replay_poly250() {
    let data = include_bytes!("data/selection26_poly250.bin");
    let rows = parse_rows(data, 250);
    for (i, row) in rows.iter().enumerate() {
        let pixels = row.get("pixels").as_array().unwrap();
        let pixel_flat: Vec<f64> = pixels
            .iter()
            .flat_map(|p| p.as_array().unwrap().iter())
            .map(|v| v.as_f64().unwrap())
            .collect();
        let point_count = pixels.len();
        let visibility = to_u8s(row.get("visibility"));
        let offsets = to_u64s(row.get("offsets"));
        let cursor = to_f64s(row.get("cursor"));
        let limit = row.get("limit").as_f64().unwrap();
        let curve_count = offsets.len() - 1;
        let exp_index = row.get("index").as_i128().unwrap();
        let exp_distance = row.get("distance").as_f64().unwrap();

        let mut idx = u64::MAX;
        let mut dis = f64::INFINITY;
        let code = unsafe {
            narwhal_selection_core::narwhal_nearest_screen_polyline_f64(
                pixel_flat.as_ptr(),
                visibility.as_ptr(),
                point_count,
                offsets.as_ptr(),
                curve_count,
                cursor.as_ptr(),
                limit,
                &mut idx,
                &mut dis,
            )
        };
        let miss = exp_index == i128::from(u64::MAX);
        if miss {
            assert_eq!(code, 0, "row{}: expected miss code 0, got {}", i, code);
            assert_eq!(idx, u64::MAX, "row{}: expected idx U64MAX", i);
            assert!(dis.is_infinite(), "row{}: expected dis inf", i);
        } else {
            assert_eq!(code, 1, "row{}: expected hit code 1, got {}", i, code);
            assert_eq!(idx, exp_index as u64, "row{}: idx mismatch", i);
            assert_eq!(dis, exp_distance, "row{}: dist mismatch", i);
        }
    }
}

// ---------------------------------------------------------------------------
// snap200: narwhal_projected_snap_distances_f64
// ---------------------------------------------------------------------------
#[test]
fn replay_snap200() {
    let data = include_bytes!("data/selection26_snap200.bin");
    let rows = parse_rows(data, 200);
    for (i, row) in rows.iter().enumerate() {
        let points = row.get("points").as_array().unwrap();
        let flat: Vec<f64> = points
            .iter()
            .flat_map(|p| p.as_array().unwrap().iter())
            .map(|v| v.as_f64().unwrap())
            .collect();
        let count = points.len();
        let mouse = to_f64s(row.get("mouse"));
        let radius = row.get("radius").as_f64().unwrap();
        let indices_exp = row.get("indices").as_array().unwrap();
        let distances_exp = row.get("distances").as_array().unwrap();
        let k = indices_exp.len();

        let cap = if count == 0 { 1 } else { count };
        let mut indices = vec![0u64; cap];
        let mut distances = vec![0.0f64; cap];
        let mut out_count: u64 = 0;
        let code = unsafe {
            narwhal_selection_core::narwhal_projected_snap_distances_f64(
                PERSPECTIVE.as_ptr(),
                flat.as_ptr(),
                count,
                800.0,
                600.0,
                mouse.as_ptr(),
                radius,
                indices.as_mut_ptr(),
                distances.as_mut_ptr(),
                &mut out_count,
            )
        };
        assert_eq!(code, 0, "row{}: code {}", i, code);
        assert_eq!(
            out_count, k as u64,
            "row{}: out_count {} vs {}",
            i, out_count, k
        );
        for j in 0..k {
            assert_eq!(
                indices[j],
                indices_exp[j].as_i128().unwrap() as u64,
                "row{} idx[{}]",
                i,
                j
            );
            assert_eq!(
                distances[j],
                distances_exp[j].as_f64().unwrap(),
                "row{} dist[{}]",
                i,
                j
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Fixture-integrity guard: a corpus whose rows were truncated and whose stored
// count was updated to match must still be rejected by the per-corpus expected
// count pinned in the tests above (a decoder that trusted the stored count
// field alone would accept such a fixture).
// ---------------------------------------------------------------------------
fn build_tagged_fixture(count: u64, rows: u64) -> Vec<u8> {
    // Root Map { "provenance": "", "count": <count>, "rows": [Null; <rows>] }
    // in the tagged binary format used by the corpora under `data/`.
    let mut buf = Vec::with_capacity(64 + rows as usize);
    buf.push(7); // Map
    buf.extend_from_slice(&3u32.to_le_bytes());
    buf.push(5); // key "provenance"
    buf.extend_from_slice(&10u32.to_le_bytes());
    buf.extend_from_slice(b"provenance");
    buf.push(5); // value ""
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.push(5); // key "count"
    buf.extend_from_slice(&5u32.to_le_bytes());
    buf.extend_from_slice(b"count");
    buf.push(4); // value i128
    buf.extend_from_slice(&(count as i128).to_le_bytes());
    buf.push(5); // key "rows"
    buf.extend_from_slice(&4u32.to_le_bytes());
    buf.extend_from_slice(b"rows");
    buf.push(6); // value Array of Null
    buf.extend_from_slice(&(rows as u32).to_le_bytes());
    buf.extend_from_slice(&vec![0u8; rows as usize]);
    buf
}

#[test]
fn count_pin_rejects_truncated_fixture() {
    // 499 rows with the stored count updated to 499: accepted only when the
    // expected count is 499, rejected by the screen500 pin of 500.
    let truncated = build_tagged_fixture(499, 499);
    assert!(
        std::panic::catch_unwind(|| parse_rows(&truncated, 500)).is_err(),
        "pinned expected count 500 must reject a 499-row fixture"
    );
    assert_eq!(parse_rows(&truncated, 499).len(), 499);
    // A stored count that disagrees with the rows array is rejected even when
    // the expected count matches the rows.
    let inconsistent = build_tagged_fixture(498, 499);
    assert!(
        std::panic::catch_unwind(|| parse_rows(&inconsistent, 499)).is_err(),
        "stored count field must agree with the rows array"
    );
}

// ---------------------------------------------------------------------------
// Issue #766 (test_04): pin curves100 capture size, row count, schema & SHA-256
// ---------------------------------------------------------------------------
const CURVES100_EXPECTED_COUNT: usize = 100;
const CURVES100_EXPECTED_SIZE: usize = 409_495;
const CURVES100_EXPECTED_SHA256: &str =
    "fa0b5b48f941af852c4f6234a6f726bf15c0bffe8a4c71b09e1366c3044469f7";

/// Minimal FIPS 180-4 SHA-256 (zero external crate dependencies).
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

#[test]
fn test_04_curves100_fixture_pin_and_tamper_rejection() {
    let data = include_bytes!("data/selection26_curves100.bin");
    assert_eq!(
        data.len(),
        CURVES100_EXPECTED_SIZE,
        "selection26_curves100.bin byte size drifted"
    );
    assert_eq!(
        sha256_hex(data),
        CURVES100_EXPECTED_SHA256,
        "selection26_curves100.bin SHA-256 drifted"
    );
    let rows = parse_rows(data, CURVES100_EXPECTED_COUNT);
    for (i, row) in rows.iter().enumerate() {
        let curves = row.get("curves").as_array().unwrap();
        let rect = to_f64s(row.get("rect"));
        let statuses = row.get("statuses").as_array().unwrap();
        assert_eq!(rect.len(), 4, "row{i}: rect must have 4 elements");
        assert_eq!(
            curves.len(),
            statuses.len(),
            "row{i}: curves/statuses length mismatch"
        );
    }

    // Negative control 1: a 1-byte edited copy fails the SHA-256 pin.
    let mut edited = data.to_vec();
    edited[0] ^= 0x01;
    assert_ne!(
        sha256_hex(&edited),
        CURVES100_EXPECTED_SHA256,
        "edited curves100 copy must fail SHA-256 calibration pin"
    );

    // Negative control 2: a 99-row truncated fixture fails the pinned row count.
    let truncated = build_tagged_fixture(99, 99);
    assert!(
        std::panic::catch_unwind(|| parse_rows(&truncated, CURVES100_EXPECTED_COUNT)).is_err(),
        "pinned curves100 count 100 must reject a 99-row truncated fixture"
    );
}

// ---------------------------------------------------------------------------
// Issue #768: SHA-256, byte-size, row-count, and per-row schema pin for the
// tracked near250 and snap200 captures, with tamper/truncation rejection.
// ---------------------------------------------------------------------------
fn near_snap_sha256_hex(input: &[u8]) -> String {
    const NEAR_SNAP_K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((input.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(NEAR_SNAP_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let delta = [a, b, c, d, e, f, g, hh];
        for i in 0..8 {
            h[i] = h[i].wrapping_add(delta[i]);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn verify_pinned_capture(
    data: &[u8],
    expected_size: usize,
    expected_sha256: &str,
    expected_rows: usize,
    expected_fields: &[&str],
) -> Result<usize, String> {
    if data.len() != expected_size {
        return Err(format!(
            "byte length {} != pinned {}",
            data.len(),
            expected_size
        ));
    }
    let actual_sha256 = near_snap_sha256_hex(data);
    if actual_sha256 != expected_sha256 {
        return Err(format!(
            "sha256 {} != pinned {}",
            actual_sha256, expected_sha256
        ));
    }
    let rows = parse_rows(data, expected_rows);
    for (row_idx, row) in rows.iter().enumerate() {
        let Value::Map(pairs) = row else {
            return Err(format!("row {row_idx} is not a map"));
        };
        let keys: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
        if keys.len() != expected_fields.len()
            || !expected_fields.iter().all(|field| keys.contains(field))
        {
            return Err(format!(
                "row {row_idx} keys {keys:?} != pinned {expected_fields:?}"
            ));
        }
    }
    Ok(rows.len())
}

#[test]
fn test_06_near250_and_snap200_pin_hash_schema_and_reject_tampering() {
    const NEAR_DATA: &[u8] = include_bytes!("data/selection26_near250.bin");
    const NEAR_SIZE: usize = 642_771;
    const NEAR_SHA256: &str = "d4839ed1d7983ef16c2f2794b149182b5e933dd24e3b314fd52f0f1fbc60813d";
    const NEAR_FIELDS: [&str; 4] = ["matrix", "polylines", "mouse", "rows"];

    const SNAP_DATA: &[u8] = include_bytes!("data/selection26_snap200.bin");
    const SNAP_SIZE: usize = 344_349;
    const SNAP_SHA256: &str = "322dae45a2cd429be6090b31c8e4ab71bd46b0433a8fe52bc8e90e693f159f99";
    const SNAP_FIELDS: [&str; 5] = ["points", "mouse", "radius", "indices", "distances"];

    assert_eq!(
        verify_pinned_capture(NEAR_DATA, NEAR_SIZE, NEAR_SHA256, 250, &NEAR_FIELDS),
        Ok(250),
        "near250 capture must match pinned size, SHA-256, count, and full-corpus schema"
    );
    assert_eq!(
        verify_pinned_capture(SNAP_DATA, SNAP_SIZE, SNAP_SHA256, 200, &SNAP_FIELDS),
        Ok(200),
        "snap200 capture must match pinned size, SHA-256, count, and full-corpus schema"
    );

    // Truncated copy must be rejected.
    let truncated_near = &NEAR_DATA[..NEAR_DATA.len() - 16];
    assert!(
        verify_pinned_capture(truncated_near, NEAR_SIZE, NEAR_SHA256, 250, &NEAR_FIELDS).is_err(),
        "truncated near250 copy must be rejected by the pin"
    );

    // Single-bit edited copies must be rejected by the SHA-256 pin.
    let mut edited_near = NEAR_DATA.to_vec();
    *edited_near.last_mut().unwrap() ^= 0x01;
    assert!(
        verify_pinned_capture(&edited_near, NEAR_SIZE, NEAR_SHA256, 250, &NEAR_FIELDS).is_err(),
        "edited near250 copy must be rejected by the SHA-256 pin"
    );

    let mut edited_snap = SNAP_DATA.to_vec();
    *edited_snap.last_mut().unwrap() ^= 0x01;
    assert!(
        verify_pinned_capture(&edited_snap, SNAP_SIZE, SNAP_SHA256, 200, &SNAP_FIELDS).is_err(),
        "edited snap200 copy must be rejected by the SHA-256 pin"
    );

    // Truncated count-matched fixture (199 vs pinned 200 for snap200) must be rejected.
    let truncated_snap_rows = build_tagged_fixture(199, 199);
    assert!(
        std::panic::catch_unwind(|| parse_rows(&truncated_snap_rows, 200)).is_err(),
        "pinned expected count 200 must reject a 199-row snap fixture"
    );
}

// ---------------------------------------------------------------------------
// Issue #767: SHA-256 + schema + row-count pin for tracked public captures
// (selection26_poly250.bin and nearest_curve_numpy_capture.json), with
// negative controls against truncated and edited copies.
// ---------------------------------------------------------------------------
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{word:08x}"));
    }
    hex
}

fn verify_poly250_pin(bytes: &[u8]) -> Result<usize, &'static str> {
    const EXPECTED_SIZE: usize = 629_002;
    const EXPECTED_SHA256: &str =
        "765adce5170f360c4a2d4eb37c129ce36e2e73bea4b8224f658f4914ca25d59a";
    if bytes.len() != EXPECTED_SIZE {
        return Err("poly250 byte length mismatch");
    }
    if sha256_hex(bytes) != EXPECTED_SHA256 {
        return Err("poly250 sha256 mismatch");
    }
    let rows = parse_rows(bytes, 250);
    for row in &rows {
        for field in [
            "pixels",
            "visibility",
            "offsets",
            "cursor",
            "limit",
            "index",
            "distance",
        ] {
            let _ = row.get(field);
        }
    }
    Ok(rows.len())
}

fn verify_nearest_curve_capture_pin(bytes: &[u8]) -> Result<usize, &'static str> {
    const EXPECTED_SIZE: usize = 2_545;
    const EXPECTED_SHA256: &str =
        "e3ac5c4eb95dfc6372fa778f2b958f6a44ea38b0419bd2e9ee1d75b0f6fbc130";
    if bytes.len() != EXPECTED_SIZE {
        return Err("nearest_curve capture byte length mismatch");
    }
    if sha256_hex(bytes) != EXPECTED_SHA256 {
        return Err("nearest_curve capture sha256 mismatch");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "invalid utf8")?;
    let marker = "\"random\":[[";
    let start = text.find(marker).ok_or("missing random array")? + "\"random\":".len();
    let end = text.rfind("]]").ok_or("unterminated random array")? + 2;
    let body = &text[start + 1..end - 1];
    let mut row_count = 0usize;
    for pair in body.split("],[") {
        let trimmed = pair.trim_matches(|c| c == '[' || c == ']');
        let mut parts = trimmed.split(',');
        let idx: i64 = parts
            .next()
            .ok_or("missing index")?
            .parse()
            .map_err(|_| "bad index")?;
        let dist: f64 = parts
            .next()
            .ok_or("missing distance")?
            .parse()
            .map_err(|_| "bad distance")?;
        if parts.next().is_some() || idx < -1 || !dist.is_finite() || dist < 0.0 {
            return Err("invalid capture row");
        }
        row_count += 1;
    }
    if row_count != 100 {
        return Err("nearest_curve capture row count mismatch");
    }
    Ok(row_count)
}

#[test]
fn test_05_poly250_and_nearest_curve_capture_integrity() {
    let poly_bytes = include_bytes!("data/selection26_poly250.bin");
    assert_eq!(verify_poly250_pin(poly_bytes), Ok(250));

    // Negative controls: truncated and 1-byte-edited copies must fail the pin.
    assert!(verify_poly250_pin(&poly_bytes[..poly_bytes.len() - 1]).is_err());
    let mut edited_poly = poly_bytes.to_vec();
    edited_poly[0] ^= 0x01;
    assert!(verify_poly250_pin(&edited_poly).is_err());

    let curve_bytes = include_bytes!("data/nearest_curve_numpy_capture.json");
    assert_eq!(verify_nearest_curve_capture_pin(curve_bytes), Ok(100));

    // Negative controls: truncated and 1-byte-edited copies must fail the pin.
    assert!(verify_nearest_curve_capture_pin(&curve_bytes[..curve_bytes.len() - 20]).is_err());
    let mut edited_curve = curve_bytes.to_vec();
    edited_curve[10] ^= 0x01;
    assert!(verify_nearest_curve_capture_pin(&edited_curve).is_err());
}

// ---------------------------------------------------------------------------
// Independent corpus pin for grouped clip/world box captures (Issue #770):
// pins byte size, SHA-256 digest, full row count (250), and per-row map schema
// against data/selection26_provenance.json, and verifies that truncated or
// single-byte-edited copies fail the pin.
// ---------------------------------------------------------------------------
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{word:08x}"));
    }
    hex
}

fn verify_corpus_pin(
    data: &[u8],
    expected_size: usize,
    expected_sha256: &str,
    expected_rows: usize,
    expected_fields: &[&str],
) -> Result<(), String> {
    if data.len() != expected_size {
        return Err(format!(
            "corpus byte length {} != pinned {}",
            data.len(),
            expected_size
        ));
    }
    let digest = sha256_hex(data);
    if digest != expected_sha256 {
        return Err(format!(
            "corpus sha256 {digest} != pinned {expected_sha256}"
        ));
    }
    let rows = parse_rows(data, expected_rows);
    for (i, row) in rows.iter().enumerate() {
        let Value::Map(pairs) = row else {
            return Err(format!("row {i} is not a map"));
        };
        let keys: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
        if keys != expected_fields {
            return Err(format!(
                "row {i} schema {keys:?} != pinned {expected_fields:?}"
            ));
        }
    }
    Ok(())
}

#[test]
fn test_08_grouped_box_corpus_pins_count_schema_and_hash() {
    const CLIP_SIZE: usize = 793_139;
    const CLIP_SHA256: &str = "50408158bfd753fd8bad78405ec9b7c197745bd0baf0fc3f76e6f344f58ae49b";
    const CLIP_FIELDS: [&str; 4] = ["clip", "offsets", "point_flags", "boxes"];

    const WORLD_SIZE: usize = 533_858;
    const WORLD_SHA256: &str = "103ffe0f2277f901a01bb366a28c5e05679c230b33e875527ccb5b1e93dc108a";
    const WORLD_FIELDS: [&str; 5] = ["matrix", "points", "offsets", "flags", "boxes"];

    let clip_data = include_bytes!("data/selection26_clip250.bin");
    verify_corpus_pin(clip_data, CLIP_SIZE, CLIP_SHA256, 250, &CLIP_FIELDS)
        .expect("clip250 corpus must satisfy pinned size, sha256, count, and row schema");

    let world_data = include_bytes!("data/selection26_worldboxes250.bin");
    verify_corpus_pin(world_data, WORLD_SIZE, WORLD_SHA256, 250, &WORLD_FIELDS)
        .expect("worldboxes250 corpus must satisfy pinned size, sha256, count, and row schema");

    // Negative control 1: truncated copy must fail the pin.
    let truncated = &world_data[..world_data.len() - 1];
    assert!(
        verify_corpus_pin(truncated, WORLD_SIZE, WORLD_SHA256, 250, &WORLD_FIELDS).is_err(),
        "truncated worldboxes250 copy must be rejected by corpus pin"
    );

    // Negative control 2: single-byte edited copy (same length) must fail the SHA-256 pin.
    let mut edited_clip = clip_data.to_vec();
    edited_clip[128] ^= 0x01;
    assert!(
        verify_corpus_pin(&edited_clip, CLIP_SIZE, CLIP_SHA256, 250, &CLIP_FIELDS).is_err(),
        "edited clip250 copy must be rejected by sha256 pin"
    );

    let mut edited_world = world_data.to_vec();
    edited_world[128] ^= 0x01;
    assert!(
        verify_corpus_pin(&edited_world, WORLD_SIZE, WORLD_SHA256, 250, &WORLD_FIELDS).is_err(),
        "edited worldboxes250 copy must be rejected by sha256 pin"
    );
}

// ---------------------------------------------------------------------------
// Issue #769: 100 randomized nearest-curve batches from
// data/nearest_curve_numpy_capture.json (seed 0x5049434B)
// ---------------------------------------------------------------------------
const NEAREST_CURVE_CAPTURE_BYTES: &[u8] = include_bytes!("data/nearest_curve_numpy_capture.json");
const NEAREST_CURVE_CAPTURE_LEN: usize = 2545;
const NEAREST_CURVE_CAPTURE_SHA256: &str =
    "e3ac5c4eb95dfc6372fa778f2b958f6a44ea38b0419bd2e9ee1d75b0f6fbc130";
const NEAREST_CURVE_CAPTURE_ROWS: usize = 100;

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(out, "{word:08x}");
    }
    out
}

fn parse_and_verify_nearest_curve_capture(raw: &[u8]) -> Result<Vec<(i64, f64)>, String> {
    if raw.len() != NEAREST_CURVE_CAPTURE_LEN {
        return Err(format!(
            "capture byte length {} != pinned {}",
            raw.len(),
            NEAREST_CURVE_CAPTURE_LEN
        ));
    }
    let digest = sha256_hex(raw);
    if digest != NEAREST_CURVE_CAPTURE_SHA256 {
        return Err(format!(
            "capture sha256 {digest} != pinned {NEAREST_CURVE_CAPTURE_SHA256}"
        ));
    }
    let text = std::str::from_utf8(raw).map_err(|e| format!("non-UTF-8 capture: {e}"))?;
    if !text.starts_with("{\"about\":\"") {
        return Err("capture schema missing leading \"about\" field".into());
    }
    let marker = "\"random\":[";
    let start = text
        .find(marker)
        .ok_or_else(|| "capture schema missing \"random\" array".to_string())?
        + marker.len();
    let tail = text[start..]
        .trim_end()
        .strip_suffix("]}")
        .ok_or_else(|| "capture schema missing closing \"]}\"".to_string())?;
    let mut rows = Vec::with_capacity(NEAREST_CURVE_CAPTURE_ROWS);
    let mut rest = tail;
    while !rest.is_empty() {
        let inner = rest
            .strip_prefix('[')
            .ok_or_else(|| format!("expected '[' at row {}", rows.len()))?;
        let close = inner
            .find(']')
            .ok_or_else(|| format!("unterminated row {}", rows.len()))?;
        let pair = &inner[..close];
        let mut parts = pair.split(',');
        let idx_str = parts
            .next()
            .ok_or_else(|| format!("missing index at row {}", rows.len()))?;
        let dist_str = parts
            .next()
            .ok_or_else(|| format!("missing distance at row {}", rows.len()))?;
        if parts.next().is_some() {
            return Err(format!("extra element at row {}", rows.len()));
        }
        let idx: i64 = idx_str
            .trim()
            .parse()
            .map_err(|e| format!("bad index at row {}: {e}", rows.len()))?;
        let dist: f64 = dist_str
            .trim()
            .parse()
            .map_err(|e| format!("bad distance at row {}: {e}", rows.len()))?;
        if idx < -1 || !dist.is_finite() {
            return Err(format!("invalid row {} value ({idx}, {dist})", rows.len()));
        }
        rows.push((idx, dist));
        rest = &inner[close + 1..];
        if let Some(next) = rest.strip_prefix(',') {
            rest = next;
        } else if !rest.is_empty() {
            return Err(format!("unexpected separator after row {}", rows.len()));
        }
    }
    if rows.len() != NEAREST_CURVE_CAPTURE_ROWS {
        return Err(format!(
            "capture row count {} != pinned {}",
            rows.len(),
            NEAREST_CURVE_CAPTURE_ROWS
        ));
    }
    Ok(rows)
}

/// Minimal bit-exact implementation of NumPy's `default_rng(seed: u32)` (SeedSequence + PCG64).
struct NumpyPcg64 {
    state: u128,
    inc: u128,
    has_uint32: bool,
    uinteger: u32,
}

impl NumpyPcg64 {
    const MULT: u128 = (2549297995355413924u128 << 64) | 4865540595714422341u128;

    fn from_u32_seed(seed: u32) -> Self {
        const INIT_A: u32 = 0x43b0d7e5;
        const MULT_A: u32 = 0x931e8875;
        const INIT_B: u32 = 0x8b51f9dd;
        const MULT_B: u32 = 0x58f38ded;
        const MIX_MULT_L: u32 = 0xca01f9dd;
        const MIX_MULT_R: u32 = 0x4973f715;

        fn hashmix(value: u32, hash_const: &mut u32) -> u32 {
            let mut v = value ^ *hash_const;
            *hash_const = hash_const.wrapping_mul(MULT_A);
            v = v.wrapping_mul(*hash_const);
            v ^ (v >> 16)
        }

        fn mix(x: u32, y: u32) -> u32 {
            let r = MIX_MULT_L
                .wrapping_mul(x)
                .wrapping_sub(MIX_MULT_R.wrapping_mul(y));
            r ^ (r >> 16)
        }

        let mut hash_const = INIT_A;
        let mut mixer = [
            hashmix(seed, &mut hash_const),
            hashmix(0, &mut hash_const),
            hashmix(0, &mut hash_const),
            hashmix(0, &mut hash_const),
        ];
        for i_src in 0..4 {
            for i_dst in 0..4 {
                if i_src != i_dst {
                    mixer[i_dst] = mix(mixer[i_dst], hashmix(mixer[i_src], &mut hash_const));
                }
            }
        }

        let mut gen_const = INIT_B;
        let mut words = [0u32; 8];
        for (i, slot) in words.iter_mut().enumerate() {
            let mut v = mixer[i % 4] ^ gen_const;
            gen_const = gen_const.wrapping_mul(MULT_B);
            v = v.wrapping_mul(gen_const);
            *slot = v ^ (v >> 16);
        }
        let u64s = [
            u64::from(words[0]) | (u64::from(words[1]) << 32),
            u64::from(words[2]) | (u64::from(words[3]) << 32),
            u64::from(words[4]) | (u64::from(words[5]) << 32),
            u64::from(words[6]) | (u64::from(words[7]) << 32),
        ];
        let init_state = (u128::from(u64s[0]) << 64) | u128::from(u64s[1]);
        let init_seq = (u128::from(u64s[2]) << 64) | u128::from(u64s[3]);

        let mut rng = Self {
            state: 0,
            inc: (init_seq << 1) | 1,
            has_uint32: false,
            uinteger: 0,
        };
        rng.step();
        rng.state = rng.state.wrapping_add(init_state);
        rng.step();
        rng
    }

    #[inline]
    fn step(&mut self) {
        self.state = self.state.wrapping_mul(Self::MULT).wrapping_add(self.inc);
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.step();
        let x = ((self.state >> 64) as u64) ^ (self.state as u64);
        let rot = (self.state >> 122) as u32;
        x.rotate_right(rot)
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        if self.has_uint32 {
            self.has_uint32 = false;
            self.uinteger
        } else {
            let next = self.next_u64();
            self.has_uint32 = true;
            self.uinteger = (next >> 32) as u32;
            (next & 0xffff_ffff) as u32
        }
    }

    /// Matches `rng.integers(0, 16)` (Lemire bounded uint32 path for rng <= 0xffffffff).
    #[inline]
    fn integers_0_16(&mut self) -> usize {
        (self.next_u32() >> 28) as usize
    }

    #[inline]
    fn next_double(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / 9_007_199_254_740_992.0)
    }

    #[inline]
    fn uniform(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.next_double()
    }
}

#[test]
fn test_07_replay_nearest_curve_numpy_capture_100() {
    let expected_rows = parse_and_verify_nearest_curve_capture(NEAREST_CURVE_CAPTURE_BYTES)
        .expect("pinned nearest_curve_numpy_capture.json must pass hash/count/schema verification");
    let mut rng = NumpyPcg64::from_u32_seed(0x5049_434B);
    let mut saw_hit = 0usize;
    let mut saw_miss = 0usize;

    for (row_idx, &(expected_index, expected_distance)) in expected_rows.iter().enumerate() {
        let curve_count = rng.integers_0_16();
        let mut flat: Vec<f32> = Vec::new();
        let mut offsets: Vec<u64> = Vec::with_capacity(curve_count + 1);
        offsets.push(0);
        let mut total_segs = 0u64;
        for _ in 0..curve_count {
            let seg_count = rng.integers_0_16();
            total_segs += seg_count as u64;
            for _ in 0..(seg_count * 6) {
                flat.push(rng.uniform(-6.0, 6.0) as f32);
            }
            offsets.push(total_segs);
        }
        let cursor = [rng.uniform(-200.0, 1000.0), rng.uniform(-200.0, 800.0)];
        let limit = rng.uniform(0.0, 300.0);

        let mut out_index = u64::MAX;
        let mut out_distance = f64::INFINITY;
        let seg_ptr = if flat.is_empty() {
            std::ptr::null()
        } else {
            flat.as_ptr()
        };
        let code = unsafe {
            narwhal_selection_core::narwhal_nearest_projected_curve_f32(
                PERSPECTIVE.as_ptr(),
                seg_ptr,
                total_segs as usize,
                offsets.as_ptr(),
                curve_count,
                800.0,
                600.0,
                cursor.as_ptr(),
                limit,
                &mut out_index,
                &mut out_distance,
            )
        };
        if expected_index == -1 {
            saw_miss += 1;
            assert_eq!(
                code, 0,
                "row {row_idx}: expected PICK_NO_HIT (code 0), got code={code} idx={out_index} dist={out_distance}"
            );
            assert_eq!(
                out_index,
                u64::MAX,
                "row {row_idx}: miss index must be u64::MAX"
            );
            assert!(
                out_distance.is_infinite() && out_distance.is_sign_positive(),
                "row {row_idx}: miss distance must be +inf, got {out_distance}"
            );
        } else {
            saw_hit += 1;
            assert_eq!(
                code, 1,
                "row {row_idx}: expected hit (code 1), got code={code} idx={out_index} dist={out_distance}"
            );
            assert_eq!(
                out_index, expected_index as u64,
                "row {row_idx}: index mismatch (got {out_index}, expected {expected_index})"
            );
            let tol = 1e-7 * expected_distance.max(1.0);
            assert!(
                (out_distance - expected_distance).abs() <= tol,
                "row {row_idx}: distance {out_distance} vs expected {expected_distance} (tol {tol})"
            );
        }
    }
    assert!(saw_hit > 0 && saw_miss > 0, "expected both hits and misses");
    assert_eq!(saw_hit + saw_miss, NEAREST_CURVE_CAPTURE_ROWS);
}

#[test]
fn test_07_nearest_curve_capture_pin_rejects_truncation_and_edit() {
    // Truncated copy must fail length/count/hash pin.
    let truncated = &NEAREST_CURVE_CAPTURE_BYTES[..NEAREST_CURVE_CAPTURE_BYTES.len() - 10];
    assert!(
        parse_and_verify_nearest_curve_capture(truncated).is_err(),
        "truncated capture must be rejected"
    );
    // Single-byte edited copy (same length) must fail SHA-256 pin.
    let mut edited = NEAREST_CURVE_CAPTURE_BYTES.to_vec();
    let pos = edited
        .windows(4)
        .position(|w| w == b"[13,")
        .expect("expected literal row [13, in capture");
    edited[pos + 2] = b'4'; // 13 -> 14, same byte length
    assert!(
        parse_and_verify_nearest_curve_capture(&edited).is_err(),
        "edited capture must be rejected by SHA-256 pin"
    );
}
