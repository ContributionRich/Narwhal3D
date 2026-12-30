// SPDX-License-Identifier: GPL-3.0-or-later
//! Goldens from gumball.py's documented geometry/behaviour, plus drag -> matrix.
// 0.7071 is the widget's own four-digit menu diagonal factor, not sqrt(1/2).
#![allow(clippy::approx_constant)]
use narwhal_host_gumball::*;
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

const AXES: [P3; 3] = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
/// Top view, 1 world unit = 1 px, world origin at (500, 500), screen y down.
fn top(p: P3) -> Option<[f64; 2]> {
    Some([500. + p[0], 500. - p[1]])
}
fn close(a: P3, b: P3) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
}
fn frame() -> Frame {
    Frame {
        origin: [10., 0., 0.],
        axes: AXES,
    }
}
fn settings() -> DragSettings {
    DragSettings {
        strength_percent: 100.,
        grid: None,
        cplane: Frame {
            origin: [0.; 3],
            axes: AXES,
        },
        origin_snap_px: None,
    }
}

#[test]
fn handle_positions() {
    let h = handles([0.; 3], AXES, 80., Some([0., 0., -1.]), false);
    let mv: Vec<&Handle> = h.iter().filter(|h| h.kind == KIND_MOVE).collect();
    // looking down Z: the Z arrow faces the viewer and is hidden
    assert_eq!(mv.len(), 2);
    assert!(
        close(*mv[0].hot[0].last().unwrap(), [80., 0., 0.]),
        "arrow tip at the full radius"
    );
    // the hot part starts just past the origin marker (2 x origin_half)
    assert!(close(mv[0].hot[0][0], [80. * 0.09, 0., 0.]));
    // scale square on the OPPOSITE side at 1.15 x size
    let sc = h
        .iter()
        .find(|h| h.kind == KIND_SCALE && h.axis == 0)
        .unwrap();
    let c = sc.hot[0][0];
    assert!((c[0] + 92.).abs() < 1e-9, "{c:?}");
    // menu ball at (-1,-1) diagonal, 30 px * 0.7071
    let m = h.iter().find(|h| h.kind == KIND_MENU).unwrap();
    let (sx, sy) = m.hot[0]
        .iter()
        .fold((0., 0.), |a, p| (a.0 + p[0], a.1 + p[1]));
    let n = (m.hot[0].len() - 1) as f64; // closed ring repeats the first point
    let first = m.hot[0][0];
    let cx = (sx - first[0]) / n;
    let cy = (sy - first[1]) / n;
    assert!(
        (cx + 30. * 0.7071).abs() < 1e-9 && (cy + 30. * 0.7071).abs() < 1e-9,
        "{cx} {cy}"
    );
    assert_eq!(h.last().unwrap().kind, KIND_MENU);
}

#[test]
fn pick_priority_and_tolerances() {
    let h = handles([0.; 3], AXES, 80., Some([0., 0., -1.]), false);
    let at = |p: [f64; 2]| {
        pick(&h, &top, [500. + p[0], 500. - p[1]], 80.).map(|i| (h[i].kind, h[i].axis))
    };
    assert_eq!(at([60., 5.]), Some((KIND_MOVE, 0)));
    assert_eq!(at([40., -12.]), None, "beyond the 11 px tolerance");
    assert_eq!(at([40., -10.5]), Some((KIND_MOVE, 0)));
    assert_eq!(
        at([60., 12.]),
        Some((KIND_ROTATE, 2)),
        "the Z rotate arc at r = 68"
    );
    assert_eq!(at([0., 0.]), Some((KIND_ORIGIN, -1)));
    assert_eq!(at([0., 70.]), Some((KIND_MOVE, 1)));
    // menu ball: its ring held to radius 5 + 2 px margin = 7 px, not the general 11
    let c = -30. * 0.7071;
    assert_eq!(at([c - 5. - 6.5, c]), Some((KIND_MENU, -1)));
    assert_eq!(at([c - 5. - 8., c]), None);
}

#[test]
fn modes_route_like_the_app() {
    assert_eq!(
        drag_mode(KIND_PLANE, true, false),
        Some((Mode::Scale2D, true))
    );
    assert_eq!(
        drag_mode(KIND_SCALE, true, false),
        Some((Mode::Scale3D, true))
    );
    assert_eq!(
        drag_mode(KIND_MOVE, false, true),
        Some((Mode::ExtrudeAxis, true))
    );
    assert_eq!(
        drag_mode(KIND_ROTATE, false, true),
        Some((Mode::Extrude, false))
    );
    assert_eq!(
        drag_mode(KIND_EXTRUDE_HANDLE, true, false),
        Some((Mode::ExtrudeBoth, false))
    );
    assert!(not_implemented_message(Mode::Extrude, KIND_ROTATE)
        .unwrap()
        .contains("loft"));
    let f = frame();
    assert_eq!(
        Drag::begin(
            KIND_ROTATE,
            2,
            false,
            true,
            f,
            [[0.; 2]; 2],
            1.,
            1.,
            [0.; 2],
            None
        )
        .err(),
        Some(Refusal::NotImplemented)
    );
    assert!(copy_is_available(Mode::Move) && !copy_is_available(Mode::Rotate));
    assert!(alt_release_ends_copy(250.) && !alt_release_ends_copy(249.));
}

#[test]
fn move_drag_is_screen_space_with_strength_and_grid() {
    // x axis drawn from (500,500) to (580,500): 80 px for 80 world units
    let ax = [[500., 500.], [580., 500.]];
    let mut d = Drag::begin(
        KIND_MOVE,
        0,
        false,
        false,
        frame(),
        ax,
        80.,
        0.,
        [520., 500.],
        None,
    )
    .unwrap();
    let u = d
        .update(
            &Pointer {
                mouse: [543.4, 530.],
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert!(close(apply(&u.total, [0.; 3]), [23.4, 0., 0.]));
    let mut s = settings();
    s.strength_percent = 50.;
    let u = d
        .update(
            &Pointer {
                mouse: [543.4, 500.],
                ..Default::default()
            },
            &s,
        )
        .unwrap();
    assert!(close(apply(&u.total, [0.; 3]), [11.7, 0., 0.]));
    s.grid = Some(5.);
    let u = d
        .update(
            &Pointer {
                mouse: [543.4, 500.],
                ..Default::default()
            },
            &s,
        )
        .unwrap();
    assert!(
        close(apply(&u.total, [0.; 3]), [25., 0., 0.]),
        "grid snaps the distance, strength not applied"
    );
}

#[test]
fn rotate_with_shift_steps() {
    let f = Frame {
        origin: [0.; 3],
        axes: AXES,
    };
    let mut d = Drag::begin(
        KIND_ROTATE,
        2,
        false,
        false,
        f,
        [[0.; 2]; 2],
        1.,
        1.,
        [0.; 2],
        Some([10., 0., 0.]),
    )
    .unwrap();
    let a = 50f64.to_radians();
    let p = [10. * a.cos(), 10. * a.sin(), 0.];
    let u = d
        .update(
            &Pointer {
                plane_point: Some(p),
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert!((d.total - a).abs() < 1e-12);
    assert!(
        close(apply(&u.total, [1., 0., 0.]), [a.cos(), a.sin(), 0.]),
        "right-handed about +Z"
    );
    let u = d
        .update(
            &Pointer {
                plane_point: Some(p),
                shift: true,
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert!(
        (d.total - FRAC_PI_4).abs() < 1e-12,
        "50 deg snaps to 45 with Shift"
    );
    assert!(close(
        apply(&u.total, [1., 0., 0.]),
        [FRAC_PI_4.cos(), FRAC_PI_4.sin(), 0.]
    ));
    // keep turning: angles accumulate past 180
    for k in 1..=6 {
        let t = a + k as f64 * 0.5;
        d.update(
            &Pointer {
                plane_point: Some([10. * t.cos(), 10. * t.sin(), 0.]),
                ..Default::default()
            },
            &settings(),
        );
    }
    assert!((d.total - (a + 3.0)).abs() < 1e-9);
}

#[test]
fn scale_1d_3d_and_2d() {
    let f = Frame {
        origin: [0.; 3],
        axes: AXES,
    };
    // the X scale handle sits at -92 (opposite side); drawn axis is the handle direction
    let ax = [[500., 500.], [420., 500.]];
    let mut d = Drag::begin(
        KIND_SCALE,
        0,
        false,
        false,
        f,
        ax,
        80.,
        92.,
        [408., 500.],
        None,
    )
    .unwrap();
    // drag 46 px further out: factor (92 + 46) / 92 = 1.5, along X only
    let u = d
        .update(
            &Pointer {
                mouse: [362., 500.],
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert!(close(apply(&u.total, [2., 2., 2.]), [3., 2., 2.]));
    let u = d
        .update(
            &Pointer {
                mouse: [362., 500.],
                shift: true,
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert_eq!(d.mode, Mode::Scale3D);
    assert!(close(apply(&u.total, [2., 2., 2.]), [3., 3., 3.]));
    // dragging past the origin flattens, never mirrors
    let u = d
        .update(
            &Pointer {
                mouse: [700., 500.],
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert!(apply(&u.total, [2., 0., 0.])[0] > 0.);
    // Scale2D on the XY plane handle: ratio of in-plane distances, Z untouched
    let mut p = Drag::begin(
        KIND_PLANE,
        2,
        true,
        false,
        f,
        [[0.; 2]; 2],
        1.,
        1.,
        [0.; 2],
        Some([3., 4., 0.]),
    )
    .unwrap();
    let u = p
        .update(
            &Pointer {
                plane_point: Some([6., 8., 0.]),
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert!(close(apply(&u.total, [1., 1., 1.]), [2., 2., 1.]));
}

#[test]
fn plane_and_origin_moves_snap_the_centre() {
    let f = frame();
    let mut p = Drag::begin(
        KIND_PLANE,
        2,
        false,
        false,
        f,
        [[0.; 2]; 2],
        1.,
        1.,
        [0.; 2],
        Some([11., 1., 0.]),
    )
    .unwrap();
    // the cursor leaves the plane: only the in-plane part moves
    let u = p
        .update(
            &Pointer {
                plane_point: Some([14., 5., 9.]),
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert!(close(apply(&u.total, [0.; 3]), [3., 4., 0.]));
    // grid snap puts the widget centre on the grid point
    let mut s = settings();
    s.grid = Some(5.);
    let u = p
        .update(
            &Pointer {
                plane_point: Some([16.2, 3.1, 0.]),
                ..Default::default()
            },
            &s,
        )
        .unwrap();
    assert!(close(apply(&u.total, f.origin), [15., 5., 0.]));
    // origin handle with a Snappy object snap: centre lands exactly on it
    let mut o = Drag::begin(
        KIND_ORIGIN,
        -1,
        false,
        false,
        f,
        [[0.; 2]; 2],
        1.,
        1.,
        [0.; 2],
        Some([11., 1., 0.]), /* grabbed off the centre */
    )
    .unwrap();
    let u = o
        .update(
            &Pointer {
                plane_point: Some([12., 1., 0.]),
                snap: Some([12.5, 1.5, 3.]),
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert!(close(apply(&u.total, f.origin), [12.5, 1.5, 3.]));
}

#[test]
fn typed_values() {
    let f = frame();
    assert!(close(
        apply(&typed(Mode::Move, 1, 7., &f).unwrap(), [0.; 3]),
        [0., 7., 0.]
    ));
    let r = typed(Mode::Rotate, 2, 90., &f).unwrap();
    assert!(
        close(apply(&r, [11., 0., 0.]), [10., 1., 0.]),
        "about the gumball origin"
    );
    assert!(close(
        apply(&typed(Mode::Scale, 0, 2., &f).unwrap(), [11., 1., 1.]),
        [12., 1., 1.]
    ));
    assert!(close(
        apply(&typed(Mode::Scale3D, 0, 2., &f).unwrap(), [11., 1., 1.]),
        [12., 2., 2.]
    ));
    assert!(close(
        apply(&typed(Mode::Scale2D, 2, 2., &f).unwrap(), [11., 1., 1.]),
        [12., 2., 1.]
    ));
    assert_eq!(typed(Mode::Plane, 2, 2., &f), Err(Refusal::NoNumericValue));
    assert_eq!(typed(Mode::Scale, 0, 0., &f), Err(Refusal::BadValue));
    assert_eq!(typed(Mode::Origin, 0, 1., &f), Err(Refusal::NoNumericValue));
    let _ = FRAC_PI_2;
}

#[test]
fn extrude_modes_give_a_distance_not_a_transform() {
    let ax = [[500., 500.], [500., 420.]]; // y axis up the screen
    let mut d = Drag::begin(
        KIND_MOVE,
        1,
        false,
        true,
        frame(),
        ax,
        80.,
        0.,
        [500., 480.],
        None,
    )
    .unwrap();
    let u = d
        .update(
            &Pointer {
                mouse: [500., 450.],
                ..Default::default()
            },
            &settings(),
        )
        .unwrap();
    assert_eq!(u.total, IDENTITY);
    assert!(close(u.extrude.unwrap(), [0., 30., 0.]));
}

/// Snappy Dragging snaps arrow and plane drags too, constrained to the handle: an arrow
/// drag lands the centre on the snap point's projection onto the axis, a plane drag on
/// its projection into the plane. The mouse alone would give a different answer, so a
/// handler that ignores the snap fails.
#[test]
fn snappy_arrow_and_plane_drags_use_object_snaps() {
    let f = frame();
    let mut grid = settings();
    // object snap must beat grid snap
    grid.grid = Some(1.0);
    // X arrow: screen axis (0,0)->(1,0) per world unit; mouse moves 3 units
    let mut m = Drag::begin(
        KIND_MOVE,
        0,
        false,
        false,
        f,
        [[0., 0.], [1., 0.]],
        1.,
        1.,
        [0.; 2],
        None,
    )
    .unwrap();
    let u = m
        .update(
            &Pointer {
                mouse: [3., 0.],
                snap: Some([17.25, 4., -2.]),
                ..Default::default()
            },
            &grid,
        )
        .unwrap();
    assert!(
        close(apply(&u.total, f.origin), [17.25, 0., 0.]),
        "arrow: axis projection"
    );
    // without a snap the same drag follows the mouse (grid 1.0)
    let mut m2 = m.clone();
    let u = m2
        .update(
            &Pointer {
                mouse: [3., 0.],
                ..Default::default()
            },
            &grid,
        )
        .unwrap();
    assert!(close(apply(&u.total, f.origin), [13., 0., 0.]));
    // Z plane handle (moves in XY): snap off the plane keeps only its in-plane part
    let mut p = Drag::begin(
        KIND_PLANE,
        2,
        false,
        false,
        f,
        [[0.; 2]; 2],
        1.,
        1.,
        [0.; 2],
        Some([11., 1., 0.]),
    )
    .unwrap();
    let u = p
        .update(
            &Pointer {
                plane_point: Some([12., 1., 0.]),
                snap: Some([14.5, -3.25, 6.]),
                ..Default::default()
            },
            &grid,
        )
        .unwrap();
    assert!(
        close(apply(&u.total, f.origin), [14.5, -3.25, 0.]),
        "plane: in-plane projection"
    );
}

#[test]
fn scale_handle_snaps_to_the_origin_with_object_snap_on() {
    let f = Frame {
        origin: [0.; 3],
        axes: AXES,
    };
    let ax = [[500., 500.], [420., 500.]];
    let begin = || {
        Drag::begin(
            KIND_SCALE,
            0,
            false,
            false,
            f,
            ax,
            80.,
            92.,
            [408., 500.],
            None,
        )
        .unwrap()
    };
    let on = DragSettings {
        origin_snap_px: Some(10.),
        ..settings()
    };
    let near = Pointer {
        mouse: [495., 503.],
        ..Default::default()
    };
    // osnap on, within 10 px of the origin: flat along X exactly (MIN_SCALE)
    let mut d = begin();
    let u = d.update(&near, &on).unwrap();
    assert_eq!(d.total, MIN_SCALE);
    assert!((apply(&u.total, [2., 2., 2.])[0] - 2. * MIN_SCALE).abs() < 1e-12);
    assert!(close(
        apply(&u.total, [2., 2., 2.]),
        [2. * MIN_SCALE, 2., 2.]
    ));
    // osnap off: the plain distance ratio (92 - 87) / 92
    let mut d = begin();
    d.update(&near, &settings()).unwrap();
    assert!((d.total - 5. / 92.).abs() < 1e-9);
    // osnap on but outside the radius: unaffected
    let mut d = begin();
    d.update(
        &Pointer {
            mouse: [470., 500.],
            ..Default::default()
        },
        &on,
    )
    .unwrap();
    assert!((d.total - (92. - 62.) / 92.).abs() < 1e-9);
}
