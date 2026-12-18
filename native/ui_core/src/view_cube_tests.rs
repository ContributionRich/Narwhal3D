//! Focused view-cube projection, hit and ABI tests (#1097).
use crate::view_cube::{
    hit, layout, quat_look_from, AXIS_NONE, FACE_BACK, FACE_COUNT, FACE_FRONT, FACE_LEFT,
    FACE_RIGHT, FACE_TOP, NO_FACE,
};
use crate::view_cube_ffi::{
    narwhal_ui_view_cube_abi, narwhal_ui_view_cube_hit, narwhal_ui_view_cube_layout,
    ViewCubeFaceOut, ViewCubeHitOut,
};
use std::mem::MaybeUninit;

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
}
