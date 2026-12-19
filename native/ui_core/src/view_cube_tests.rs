//! Focused view-cube projection, cell classification, draw-list and ABI tests (#1097).
use crate::draw_list::{validate, HEADER_BYTES, OP_TEXT_RAW, OP_TRIS, RECORD_BYTES};
use crate::view_cube::{
    box_for_region, draw_list, enabled, hit, layout, quat_look_from, set_enabled, ViewCubeCell,
    ViewCubeColors, AXIS_NONE, FACE_BACK, FACE_COUNT, FACE_FRONT, FACE_LEFT, FACE_RIGHT, FACE_TOP,
    NO_FACE,
};
use crate::view_cube_ffi::{
    narwhal_ui_view_cube_abi, narwhal_ui_view_cube_draw, narwhal_ui_view_cube_enabled,
    narwhal_ui_view_cube_hit, narwhal_ui_view_cube_layout, narwhal_ui_view_cube_set_enabled,
    NarwhalViewCubeColors, NarwhalViewCubeDrawInput, ViewCubeFaceOut, ViewCubeHitOut,
};
use std::collections::BTreeMap;
use std::mem::MaybeUninit;
use std::sync::Mutex;

/// Tests that touch the View-options switch hold this lock so parallel tests
/// never observe another test's toggle.
static SWITCH_LOCK: Mutex<()> = Mutex::new(());

fn op_counts(bytes: &[u8]) -> BTreeMap<u32, usize> {
    let summary = validate(bytes).expect("a published list validates");
    let mut out = BTreeMap::new();
    for i in 0..summary.records {
        let at = HEADER_BYTES + i * RECORD_BYTES;
        let op = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        *out.entry(op).or_insert(0) += 1;
    }
    out
}

fn region_point(quad: [[f64; 2]; 4], u: f64, v: f64) -> [f64; 2] {
    let top = [
        quad[0][0] + u * (quad[1][0] - quad[0][0]),
        quad[0][1] + u * (quad[1][1] - quad[0][1]),
    ];
    let bottom = [
        quad[3][0] + u * (quad[2][0] - quad[3][0]),
        quad[3][1] + u * (quad[2][1] - quad[3][1]),
    ];
    [
        top[0] + v * (bottom[0] - top[0]),
        top[1] + v * (bottom[1] - top[1]),
    ]
}

const VIEW_TOP: [f64; 4] = [1.0, 0.0, 0.0, 0.0];
#[allow(clippy::approx_constant)]
const VIEW_FRONT: [f64; 4] = [0.7071, 0.7071, 0.0, 0.0];
const VIEW_RIGHT: [f64; 4] = [0.5, 0.5, 0.5, 0.5];

fn quat_close(a: [f64; 4], b: [f64; 4], tol: f64) -> bool {
    let pos = (0..4).all(|i| (a[i] - b[i]).abs() <= tol);
    let neg = (0..4).all(|i| (a[i] + b[i]).abs() <= tol);
    pos || neg
}

fn quat_rotate(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let p = [0.0, v[0], v[1], v[2]];
    let mul = |a: [f64; 4], b: [f64; 4]| {
        [
            a[0] * b[0] - a[1] * b[1] - a[2] * b[2] - a[3] * b[3],
            a[0] * b[1] + a[1] * b[0] + a[2] * b[3] - a[3] * b[2],
            a[0] * b[2] - a[1] * b[3] + a[2] * b[0] + a[3] * b[1],
            a[0] * b[3] + a[1] * b[2] - a[2] * b[1] + a[3] * b[0],
        ]
    };
    let r = mul(mul(q, p), [q[0], -q[1], -q[2], -q[3]]);
    [r[1], r[2], r[3]]
}

fn all_directions() -> Vec<[f64; 3]> {
    let mut out = Vec::new();
    for x in -1..=1 {
        for y in -1..=1 {
            for z in -1..=1 {
                if (x, y, z) != (0, 0, 0) {
                    out.push([x as f64, y as f64, z as f64]);
                }
            }
        }
    }
    out
}

#[test]
fn look_from_matches_blender_axis_views() {
    assert!(quat_close(
        quat_look_from([0.0, 0.0, 1.0]).unwrap(),
        VIEW_TOP,
        1e-9
    ));
    assert!(quat_close(
        quat_look_from([0.0, -1.0, 0.0]).unwrap(),
        VIEW_FRONT,
        1e-4
    ));
    assert!(quat_close(
        quat_look_from([1.0, 0.0, 0.0]).unwrap(),
        VIEW_RIGHT,
        1e-9
    ));
    // Bottom looks up with world +X still on screen and +Z pointing down the screen.
    let bottom = quat_look_from([0.0, 0.0, -1.0]).unwrap();
    let forward = quat_rotate(bottom, [0.0, 0.0, -1.0]);
    assert!((forward[2] - 1.0).abs() < 1e-9, "{forward:?}");
}

#[test]
fn every_direction_yields_a_unit_quat_facing_it() {
    for direction in all_directions() {
        let len = (direction[0] * direction[0]
            + direction[1] * direction[1]
            + direction[2] * direction[2])
            .sqrt();
        let unit = [direction[0] / len, direction[1] / len, direction[2] / len];
        let q = quat_look_from(direction).unwrap();
        let norm = q.iter().map(|v| v * v).sum::<f64>().sqrt();
        assert!((norm - 1.0).abs() < 1e-12, "{q:?}");
        let forward = quat_rotate(q, [0.0, 0.0, -1.0]);
        for axis in 0..3 {
            assert!(
                (forward[axis] + unit[axis]).abs() < 1e-9,
                "{direction:?} {forward:?}"
            );
        }
    }
    assert!(quat_look_from([0.0, 0.0, 0.0]).is_none());
    assert!(quat_look_from([f64::NAN, 0.0, 1.0]).is_none());
}

#[test]
fn identity_quat_is_a_centered_top_face() {
    let cube = layout(VIEW_TOP, [10.0, 20.0], 100.0).unwrap();
    assert!(cube.faces[FACE_TOP as usize].visible);
    for face in &cube.faces {
        if face.face != FACE_TOP {
            assert!(!face.visible, "side face {:?} visible from top", face.face);
        }
    }
    let half = 50.0 / (3.0_f64).sqrt();
    let expected = [
        [60.0 - half, 70.0 - half],
        [60.0 + half, 70.0 - half],
        [60.0 + half, 70.0 + half],
        [60.0 - half, 70.0 + half],
    ];
    for (got, want) in cube.faces[FACE_TOP as usize]
        .polygon
        .iter()
        .zip(expected.iter())
    {
        assert!((got[0] - want[0]).abs() < 1e-9 && (got[1] - want[1]).abs() < 1e-9);
    }
}

#[test]
fn perspective_view_shows_exactly_three_faces() {
    // The application's default Perspective camera quaternion.
    let q = [0.836518, 0.482962, 0.129406, 0.224139];
    let cube = layout(q, [0.0, 0.0], 64.0).unwrap();
    let visible = cube.faces.iter().filter(|f| f.visible).count();
    assert_eq!(visible, 3);
}

#[test]
fn every_projected_corner_stays_inside_the_box() {
    for direction in all_directions() {
        let q = quat_look_from(direction).unwrap();
        for origin in [[0.0, 0.0], [100.0, 50.0]] {
            let size = 58.0;
            let cube = layout(q, origin, size).unwrap();
            for face in &cube.faces {
                for p in face.polygon {
                    assert!(
                        p[0] >= origin[0] - 1e-9 && p[0] <= origin[0] + size + 1e-9,
                        "{p:?}"
                    );
                    assert!(
                        p[1] >= origin[1] - 1e-9 && p[1] <= origin[1] + size + 1e-9,
                        "{p:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn visible_face_centres_hit_their_own_axis_view() {
    for direction in all_directions() {
        let q = quat_look_from(direction).unwrap();
        let cube = layout(q, [0.0, 0.0], 80.0).unwrap();
        for face in cube.faces.iter().filter(|f| f.visible) {
            let centre = [
                face.polygon.iter().map(|p| p[0]).sum::<f64>() / 4.0,
                face.polygon.iter().map(|p| p[1]).sum::<f64>() / 4.0,
            ];
            let hit = hit(q, [0.0, 0.0], 80.0, centre).unwrap();
            assert_eq!(hit.face, face.face);
            assert_eq!((hit.cell_u, hit.cell_v), (1, 1));
            assert_eq!(hit.axis, face.face + 1);
            let expected = quat_look_from(match face.face {
                FACE_RIGHT => [1.0, 0.0, 0.0],
                FACE_LEFT => [-1.0, 0.0, 0.0],
                FACE_BACK => [0.0, 1.0, 0.0],
                FACE_FRONT => [0.0, -1.0, 0.0],
                FACE_TOP => [0.0, 0.0, 1.0],
                _ => [0.0, 0.0, -1.0],
            })
            .unwrap();
            assert!(quat_close(hit.quat, expected, 1e-9));
        }
    }
}

#[test]
fn top_face_cells_add_the_screen_adjacent_neighbour() {
    // From the top view, +X is screen right and +Y is screen up.
    let cases: [(u32, u32, [f64; 2], &str); 6] = [
        (2, 1, [1.0, 0.0], "right"),
        (0, 1, [-1.0, 0.0], "left"),
        (1, 2, [0.0, 1.0], "up"),
        (1, 0, [0.0, -1.0], "down"),
        (0, 0, [-1.0, -1.0], "down-left"),
        (2, 2, [1.0, 1.0], "up-right"),
    ];
    let size = 90.0;
    for (cu, cv, expected_xy, name) in cases {
        // Cell centre in polygon parameter space.
        let u = (cu as f64 + 0.5) / 3.0;
        let v = (cv as f64 + 0.5) / 3.0;
        let cube = layout(VIEW_TOP, [0.0, 0.0], size).unwrap();
        let p0 = cube.faces[FACE_TOP as usize].polygon[0];
        let p1 = cube.faces[FACE_TOP as usize].polygon[1];
        let p3 = cube.faces[FACE_TOP as usize].polygon[3];
        let point = [
            p0[0] + u * (p1[0] - p0[0]) + v * (p3[0] - p0[0]),
            p0[1] + u * (p1[1] - p0[1]) + v * (p3[1] - p0[1]),
        ];
        let hit = hit(VIEW_TOP, [0.0, 0.0], size, point).unwrap();
        assert_eq!((hit.cell_u, hit.cell_v), (cu, cv), "{name}");
        if cu == 1 && cv == 1 {
            continue;
        }
        assert_eq!(hit.axis, AXIS_NONE, "{name}");
        // The camera sits along d = -forward, above the cube for a top-face cell.
        let forward = quat_rotate(hit.quat, [0.0, 0.0, -1.0]);
        let camera = [-forward[0], -forward[1], -forward[2]];
        assert!(camera[2] > 0.1, "{name}: {camera:?}");
        if expected_xy[0] != 0.0 {
            assert!(
                camera[0].signum() == expected_xy[0].signum(),
                "{name}: {camera:?}"
            );
        }
        if expected_xy[1] != 0.0 {
            assert!(
                camera[1].signum() == expected_xy[1].signum(),
                "{name}: {camera:?}"
            );
        }
    }
}

#[test]
fn hit_clamps_and_misses_outside() {
    assert!(hit(VIEW_TOP, [0.0, 0.0], 50.0, [100.0, 100.0]).is_none());
    assert!(hit(VIEW_TOP, [0.0, 0.0], 50.0, [-1.0, 25.0]).is_none());
    let hit_edge = hit(VIEW_TOP, [0.0, 0.0], 50.0, [25.0, 25.0]).unwrap();
    assert_eq!((hit_edge.cell_u, hit_edge.cell_v), (1, 1));
}

#[test]
fn invalid_layout_inputs_are_refused() {
    assert!(layout([f64::NAN, 0.0, 0.0, 0.0], [0.0, 0.0], 10.0).is_none());
    assert!(layout([0.0, 0.0, 0.0, 0.0], [0.0, 0.0], 10.0).is_none());
    assert!(layout(VIEW_TOP, [f64::INFINITY, 0.0], 10.0).is_none());
    assert!(layout(VIEW_TOP, [0.0, 0.0], 0.0).is_none());
    assert!(layout(VIEW_TOP, [0.0, 0.0], f64::NAN).is_none());
    assert!(hit(VIEW_TOP, [0.0, 0.0], 10.0, [f64::NAN, 0.0]).is_none());
}

#[test]
fn ffi_contracts_and_bounds() {
    let _guard = SWITCH_LOCK.lock().unwrap();
    let switch = narwhal_ui_view_cube_enabled();
    narwhal_ui_view_cube_set_enabled(1);
    assert_eq!(narwhal_ui_view_cube_abi(), 1);
    let q = [0.836518, 0.482962, 0.129406, 0.224139];
    let b = [12.0, 34.0, 58.0];
    let mut faces = [ViewCubeFaceOut::default(); FACE_COUNT];
    let mut count = 0usize;
    let rc = unsafe {
        narwhal_ui_view_cube_layout(
            q.as_ptr(),
            b.as_ptr(),
            faces.as_mut_ptr(),
            FACE_COUNT,
            &mut count,
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(count, FACE_COUNT);
    assert_eq!(faces.iter().filter(|f| f.visible == 1).count(), 3);
    for (index, face) in faces.iter().enumerate() {
        assert_eq!(face.face as usize, index);
        assert!(face.visible <= 1);
    }

    // Too-short output reports the required count and writes no faces.
    let mut short = [ViewCubeFaceOut {
        face: 7,
        ..Default::default()
    }; FACE_COUNT - 1];
    let mut count = 0usize;
    let rc = unsafe {
        narwhal_ui_view_cube_layout(
            q.as_ptr(),
            b.as_ptr(),
            short.as_mut_ptr(),
            short.len(),
            &mut count,
        )
    };
    assert_eq!(rc, 3);
    assert_eq!(count, FACE_COUNT);
    assert!(short.iter().all(|f| f.face == 7));

    // Null pointers are argument errors.
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_layout(
                std::ptr::null(),
                b.as_ptr(),
                faces.as_mut_ptr(),
                FACE_COUNT,
                &mut count,
            )
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_layout(
                q.as_ptr(),
                std::ptr::null(),
                faces.as_mut_ptr(),
                FACE_COUNT,
                &mut count,
            )
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_layout(
                q.as_ptr(),
                b.as_ptr(),
                faces.as_mut_ptr(),
                FACE_COUNT,
                std::ptr::null_mut(),
            )
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_layout(
                q.as_ptr(),
                b.as_ptr(),
                std::ptr::null_mut(),
                FACE_COUNT,
                &mut count,
            )
        },
        1
    );

    // A centre hit returns the top face for the top view and a unit quat.
    let top = [1.0, 0.0, 0.0, 0.0];
    let b = [0.0, 0.0, 80.0];
    let mut out = MaybeUninit::<ViewCubeHitOut>::uninit();
    let rc = unsafe {
        narwhal_ui_view_cube_hit(
            top.as_ptr(),
            b.as_ptr(),
            40.0,
            40.0,
            out.as_mut_ptr(),
            std::mem::size_of::<ViewCubeHitOut>(),
        )
    };
    assert_eq!(rc, 0);
    let out = unsafe { out.assume_init() };
    assert_eq!(out.face, FACE_TOP);
    assert_eq!(out.axis, FACE_TOP + 1);
    let norm = out.quat.iter().map(|v| v * v).sum::<f64>().sqrt();
    assert!((norm - 1.0).abs() < 1e-12);

    // A miss is success with the explicit NO_FACE marker.
    let mut out = MaybeUninit::<ViewCubeHitOut>::uninit();
    let rc = unsafe {
        narwhal_ui_view_cube_hit(
            top.as_ptr(),
            b.as_ptr(),
            400.0,
            400.0,
            out.as_mut_ptr(),
            std::mem::size_of::<ViewCubeHitOut>(),
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(unsafe { out.assume_init() }.face, NO_FACE);

    // Bad output size, null output and non-finite coordinates are argument errors.
    let mut out = MaybeUninit::<ViewCubeHitOut>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_hit(top.as_ptr(), b.as_ptr(), 40.0, 40.0, out.as_mut_ptr(), 8)
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_hit(
                top.as_ptr(),
                b.as_ptr(),
                40.0,
                40.0,
                std::ptr::null_mut(),
                std::mem::size_of::<ViewCubeHitOut>(),
            )
        },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_hit(
                top.as_ptr(),
                b.as_ptr(),
                f64::NAN,
                40.0,
                out.as_mut_ptr(),
                std::mem::size_of::<ViewCubeHitOut>(),
            )
        },
        1
    );
    narwhal_ui_view_cube_set_enabled(switch);
}

#[test]
fn cell_classification_splits_each_face_into_a_three_by_three_grid() {
    // The mutation probe for the classifier: changing either divisor (3.0)
    // or the 0..2 clamp moves these nine exact cells and turns this test red.
    let size = 90.0;
    let cube = layout(VIEW_TOP, [0.0, 0.0], size).unwrap();
    let quad = cube.faces[FACE_TOP as usize].polygon;
    for cu in 0..3 {
        for cv in 0..3 {
            let point = region_point(quad, (cu as f64 + 0.5) / 3.0, (cv as f64 + 0.5) / 3.0);
            let picked = hit(VIEW_TOP, [0.0, 0.0], size, point).unwrap();
            assert_eq!((picked.cell_u, picked.cell_v), (cu, cv), "cell {cu},{cv}");
            assert_eq!(picked.face, FACE_TOP);
        }
    }
    // A point just across the internal boundary belongs to the next cell.
    let boundary = region_point(quad, 1.0 / 3.0 + 1e-6, 0.5);
    let next = hit(VIEW_TOP, [0.0, 0.0], size, boundary).unwrap();
    assert_eq!((next.cell_u, next.cell_v), (1, 1));
}

#[test]
fn draw_list_carries_polygons_colours_and_labels_in_rust() {
    let q = [0.836518, 0.482962, 0.129406, 0.224139];
    let hover = ViewCubeCell {
        face: FACE_TOP,
        u: 2,
        v: 2,
    };
    let bytes = draw_list(
        q,
        [0.0, 0.0, 58.0],
        [800, 600],
        Some(hover),
        ViewCubeColors::default(),
        1,
        9.0,
        true,
    )
    .unwrap();
    let counts = op_counts(&bytes);
    // Three visible faces: fills + outlines + dividers, a hover cell and labels.
    // Each quad_tris is one TRIS record: fill + four outline + four dividers
    // per visible face, plus one hover cell.
    assert!(counts.get(&OP_TRIS).copied().unwrap_or(0) > 3 * 9);
    assert_eq!(counts.get(&OP_TEXT_RAW).copied().unwrap_or(0), 3);
    assert_eq!(validate(&bytes).unwrap().width, 800);
    assert_eq!(validate(&bytes).unwrap().height, 600);

    // The same projection without a hover paints no highlight quad.
    let plain = draw_list(
        q,
        [0.0, 0.0, 58.0],
        [800, 600],
        None,
        ViewCubeColors::default(),
        1,
        9.0,
        true,
    )
    .unwrap();
    assert!(
        op_counts(&plain).get(&OP_TRIS).copied().unwrap_or(0)
            < counts.get(&OP_TRIS).copied().unwrap_or(0)
    );
}

#[test]
fn draw_list_is_empty_unless_the_view_options_switch_is_on() {
    let q = [0.836518, 0.482962, 0.129406, 0.224139];
    let off = draw_list(
        q,
        [0.0, 0.0, 58.0],
        [800, 600],
        None,
        ViewCubeColors::default(),
        1,
        9.0,
        false,
    )
    .unwrap();
    assert_eq!(
        validate(&off).unwrap().records,
        0,
        "off by default paints nothing"
    );
    // Invalid boxes and projections also fail closed to an empty, valid list.
    let bad = draw_list(
        q,
        [0.0, 0.0, 0.0],
        [800, 600],
        None,
        ViewCubeColors::default(),
        1,
        9.0,
        true,
    )
    .unwrap();
    assert_eq!(validate(&bad).unwrap().records, 0);
}

#[test]
fn view_options_switch_gates_the_ffi_draw_with_two_pass_output() {
    let _guard = SWITCH_LOCK.lock().unwrap();
    let previous = u32::from(set_enabled(false));
    assert_eq!(narwhal_ui_view_cube_enabled(), 0);
    assert_eq!(narwhal_ui_view_cube_set_enabled(1), 0);
    assert_eq!(narwhal_ui_view_cube_enabled(), 1);
    assert!(enabled());

    let colors = NarwhalViewCubeColors::default();
    let mut input = NarwhalViewCubeDrawInput {
        quat: [0.836518, 0.482962, 0.129406, 0.224139],
        box_: [10.0, 20.0, 58.0],
        region: [800, 600],
        hover: [NO_FACE, 0, 0],
        font_id: 1,
        font_size: 9.0,
        colors,
        reserved: [0; 2],
    };
    let mut needed = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_draw(
                &input,
                std::mem::size_of_val(&input),
                std::ptr::null_mut(),
                0,
                &mut needed,
            )
        },
        3
    );
    assert!(needed > 32);
    let mut out = vec![0u8; needed];
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_draw(
                &input,
                std::mem::size_of_val(&input),
                out.as_mut_ptr(),
                out.len(),
                &mut needed,
            )
        },
        0
    );
    assert_eq!(op_counts(&out).get(&OP_TEXT_RAW).copied().unwrap_or(0), 3);

    // A hovered cell paints one more fill quad, entirely from Rust geometry.
    input.hover = [FACE_TOP, 2, 2];
    let mut hovered = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_draw(
                &input,
                std::mem::size_of_val(&input),
                std::ptr::null_mut(),
                0,
                &mut hovered,
            )
        },
        3
    );
    let mut out = vec![0u8; hovered];
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_draw(
                &input,
                std::mem::size_of_val(&input),
                out.as_mut_ptr(),
                out.len(),
                &mut hovered,
            )
        },
        0
    );
    let plain = draw_list(
        input.quat,
        [10.0, 20.0, 58.0],
        [800, 600],
        None,
        ViewCubeColors::default(),
        1,
        9.0,
        true,
    )
    .unwrap();
    assert!(
        op_counts(&out).get(&OP_TRIS).copied().unwrap_or(0)
            > op_counts(&plain).get(&OP_TRIS).copied().unwrap_or(0)
    );

    // Off again: still a valid, empty list; a too-short buffer and a bad input fail closed.
    assert_eq!(narwhal_ui_view_cube_set_enabled(0), 1);
    let mut miss = MaybeUninit::<ViewCubeHitOut>::uninit();
    let b = [0.0, 0.0, 80.0];
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_hit(
                input.quat.as_ptr(),
                b.as_ptr(),
                40.0,
                40.0,
                miss.as_mut_ptr(),
                std::mem::size_of::<ViewCubeHitOut>(),
            )
        },
        0
    );
    assert_eq!(unsafe { miss.assume_init() }.face, NO_FACE);
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_draw(
                &input,
                std::mem::size_of_val(&input),
                out.as_mut_ptr(),
                out.len(),
                &mut needed,
            )
        },
        0
    );
    assert_eq!(validate(&out[..needed]).unwrap().records, 0);
    input.reserved = [1, 0];
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_draw(
                &input,
                std::mem::size_of_val(&input),
                out.as_mut_ptr(),
                out.len(),
                &mut needed,
            )
        },
        1
    );
    input.reserved = [0; 2];
    assert_eq!(
        unsafe { narwhal_ui_view_cube_draw(&input, 8, out.as_mut_ptr(), out.len(), &mut needed) },
        1
    );
    assert_eq!(
        unsafe {
            narwhal_ui_view_cube_draw(
                &input,
                std::mem::size_of_val(&input),
                out.as_mut_ptr(),
                8,
                &mut needed,
            )
        },
        3
    );

    assert_eq!(narwhal_ui_view_cube_set_enabled(previous), 0);
}

#[test]
fn cube_box_uses_the_chrome_corner_and_scales_with_pixels() {
    let corner = [700.0, 110.0, 720.0, 130.0];
    let box_ = box_for_region(760.0, corner, 1.0).unwrap();
    assert_eq!(box_, [760.0 - 6.0 - 58.0, 110.0 - 6.0 - 58.0, 58.0]);
    let lower_corner = [700.0, 210.0, 720.0, 230.0];
    let scaled = box_for_region(760.0, lower_corner, 2.0).unwrap();
    assert_eq!(scaled, [760.0 - 12.0 - 116.0, 210.0 - 12.0 - 116.0, 116.0]);
    assert!(box_for_region(40.0, corner, 1.0).is_none());
    assert!(box_for_region(f64::NAN, corner, 1.0).is_none());
}
