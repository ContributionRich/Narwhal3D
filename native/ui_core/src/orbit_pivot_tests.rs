use crate::orbit_pivot::{
    orbit_around_pivot, quat_rotate, resolve_orbit_pivot, DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX,
};
use crate::orbit_pivot_ffi::{
    narwhal_ui_orbit_pivot_abi, narwhal_ui_orbit_pivot_resolve, narwhal_ui_orbit_pivot_step,
    OrbitPivotResolveInput, OrbitPivotResolveOutput, OrbitPivotStepInput, OrbitPivotStepOutput,
};

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn norm3(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn quat_conj(q: [f64; 4]) -> [f64; 4] {
    [q[0], -q[1], -q[2], -q[3]]
}

/// Pinhole perspective projection of world point `p` onto a `w x h` viewport.
fn project_persp(
    p: [f64; 3],
    view_location: [f64; 3],
    view_rotation_wxyz: [f64; 4],
    view_distance: f64,
    width: f64,
    height: f64,
    focal_px: f64,
) -> (f64, f64, f64) {
    let eye = add3(
        view_location,
        quat_rotate(view_rotation_wxyz, [0.0, 0.0, view_distance]),
    );
    let cam = quat_rotate(quat_conj(view_rotation_wxyz), sub3(p, eye));
    let depth = -cam[2];
    let sx = 0.5 * width + focal_px * (cam[0] / depth);
    let sy = 0.5 * height + focal_px * (cam[1] / depth);
    (sx, sy, depth)
}

#[test]
fn resolve_pivot_matrix_covers_toggle_and_visibility() {
    let gumball_origin = [10.0, 0.0, 0.0];
    let view_center = [0.0, 0.0, 0.0];

    let on_vis = resolve_orbit_pivot(true, true, gumball_origin, view_center).unwrap();
    assert!(on_vis.use_gumball_pivot);
    assert_eq!(on_vis.pivot, gumball_origin);

    let on_hid = resolve_orbit_pivot(true, false, gumball_origin, view_center).unwrap();
    assert!(!on_hid.use_gumball_pivot);
    assert_eq!(on_hid.pivot, view_center);

    let off_vis = resolve_orbit_pivot(false, true, gumball_origin, view_center).unwrap();
    assert!(!off_vis.use_gumball_pivot);
    assert_eq!(off_vis.pivot, view_center);

    let off_hid = resolve_orbit_pivot(false, false, gumball_origin, view_center).unwrap();
    assert!(!off_hid.use_gumball_pivot);
    assert_eq!(off_hid.pivot, view_center);
}

#[test]
fn orbit_around_gumball_at_10_0_0_keeps_screen_position_invariant() {
    let gumball = [10.0, 0.0, 0.0];
    let loc0 = [0.0, 0.0, 0.0];
    // Perspective view tilted 60 deg from +Z and rotated 30 deg around +Z.
    let q_raw: [f64; 4] = [0.8365163, 0.4829629, 0.1294095, 0.2241439];
    let n = (q_raw[0] * q_raw[0] + q_raw[1] * q_raw[1] + q_raw[2] * q_raw[2] + q_raw[3] * q_raw[3])
        .sqrt();
    let q0 = [q_raw[0] / n, q_raw[1] / n, q_raw[2] / n, q_raw[3] / n];
    let dist = 40.0;

    let (sx0, sy0, d0) = project_persp(gumball, loc0, q0, dist, 1280.0, 720.0, 900.0);
    assert!(d0 > 1.0, "gumball must be in front of camera");

    let step = orbit_around_pivot(
        loc0,
        q0,
        gumball,
        85.0,
        -40.0,
        DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX,
    )
    .unwrap();

    // Orbiting around (10, 0, 0) must move view_location away from (0, 0, 0).
    assert!(norm3(sub3(step.view_location, loc0)) > 1.0);

    // Distance from camera eye to pivot (10, 0, 0) is preserved.
    let eye0 = add3(loc0, quat_rotate(q0, [0.0, 0.0, dist]));
    let eye1 = add3(
        step.view_location,
        quat_rotate(step.view_rotation_wxyz, [0.0, 0.0, dist]),
    );
    assert!((norm3(sub3(eye1, gumball)) - norm3(sub3(eye0, gumball))).abs() < 1e-11);

    // Gumball origin's screen position is unchanged (strictly < 1e-9 px, well under 1 px).
    let (sx1, sy1, d1) = project_persp(
        gumball,
        step.view_location,
        step.view_rotation_wxyz,
        dist,
        1280.0,
        720.0,
        900.0,
    );
    assert!((sx1 - sx0).abs() < 1e-9, "sx shifted: {sx0} -> {sx1}");
    assert!((sy1 - sy0).abs() < 1e-9, "sy shifted: {sy0} -> {sy1}");
    assert!((d1 - d0).abs() < 1e-11, "depth shifted: {d0} -> {d1}");
}

#[test]
fn orbit_around_view_center_leaves_view_location_unchanged() {
    let loc0 = [2.5, -3.0, 1.25];
    let q0 = [1.0, 0.0, 0.0, 0.0];
    let step = orbit_around_pivot(
        loc0,
        q0,
        loc0,
        50.0,
        25.0,
        DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX,
    )
    .unwrap();
    assert!(norm3(sub3(step.view_location, loc0)) < 1e-14);
    assert!((step.view_rotation_wxyz[0] - q0[0]).abs() > 1e-3);
}

#[test]
fn zero_drag_preserves_state_and_normalizes_quaternion() {
    let loc0 = [1.0, 2.0, 3.0];
    let step = orbit_around_pivot(
        loc0,
        [2.0, 0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        0.0,
        0.0,
        DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX,
    )
    .unwrap();
    assert_eq!(step.view_location, loc0);
    assert_eq!(step.view_rotation_wxyz, [1.0, 0.0, 0.0, 0.0]);
}

#[test]
fn inverted_camera_reverses_turntable_yaw_sign() {
    // 225 deg around +X puts camera +Y pointing toward world -Z (up_world.z < 0).
    let half = 0.5 * (225.0_f64.to_radians());
    let q_inv = [half.cos(), half.sin(), 0.0, 0.0];
    let up = quat_rotate(q_inv, [0.0, 1.0, 0.0]);
    assert!(up[2] < 0.0);

    let s = orbit_around_pivot(
        [0.0, 0.0, 0.0],
        q_inv,
        [10.0, 0.0, 0.0],
        40.0,
        0.0,
        DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX,
    )
    .unwrap();
    // Positive yaw around +Z rotates (0,0,0)-(10,0,0) = (-10,0,0) toward -Y.
    assert!(s.view_location[1] < 0.0);
}

#[test]
fn ffi_abi_layouts_and_refusals() {
    assert_eq!(narwhal_ui_orbit_pivot_abi(), 1);
    assert_eq!(std::mem::size_of::<OrbitPivotResolveInput>(), 56);
    assert_eq!(std::mem::size_of::<OrbitPivotResolveOutput>(), 32);
    assert_eq!(std::mem::size_of::<OrbitPivotStepInput>(), 104);
    assert_eq!(std::mem::size_of::<OrbitPivotStepOutput>(), 56);

    let req = OrbitPivotResolveInput {
        rotate_around_gumball: 1,
        gumball_visible: 1,
        _pad: [0; 6],
        gumball_origin: [10.0, 0.0, 0.0],
        view_location: [0.0, 0.0, 0.0],
    };
    let mut out = OrbitPivotResolveOutput::default();
    assert_eq!(
        unsafe {
            narwhal_ui_orbit_pivot_resolve(
                &req,
                std::mem::size_of::<OrbitPivotResolveInput>(),
                &mut out,
                std::mem::size_of::<OrbitPivotResolveOutput>(),
            )
        },
        0
    );
    assert_eq!(out.use_gumball_pivot, 1);
    assert_eq!(out.pivot, [10.0, 0.0, 0.0]);

    // Invalid flag (2) must fail closed without overwriting sentinel output.
    let bad_req = OrbitPivotResolveInput {
        rotate_around_gumball: 2,
        ..req
    };
    let sentinel = OrbitPivotResolveOutput {
        use_gumball_pivot: 9,
        _pad: [0; 7],
        pivot: [1.0, 2.0, 3.0],
    };
    let mut untouched = sentinel;
    assert_eq!(
        unsafe {
            narwhal_ui_orbit_pivot_resolve(
                &bad_req,
                std::mem::size_of::<OrbitPivotResolveInput>(),
                &mut untouched,
                std::mem::size_of::<OrbitPivotResolveOutput>(),
            )
        },
        1
    );
    assert_eq!(untouched, sentinel);

    // Null / wrong size / NaN / zero-quat / non-positive sensitivity refusals.
    assert_eq!(
        unsafe { narwhal_ui_orbit_pivot_resolve(std::ptr::null(), 56, &mut untouched, 32) },
        1
    );
    assert_eq!(
        unsafe { narwhal_ui_orbit_pivot_resolve(&req, 55, &mut untouched, 32) },
        1
    );
    let step_req = OrbitPivotStepInput {
        view_location: [0.0, 0.0, 0.0],
        view_rotation_wxyz: [1.0, 0.0, 0.0, 0.0],
        pivot: [10.0, 0.0, 0.0],
        dx_px: 20.0,
        dy_px: 10.0,
        sensitivity: DEFAULT_ORBIT_SENSITIVITY_RAD_PER_PX,
    };
    let mut step_out = OrbitPivotStepOutput::default();
    assert_eq!(
        unsafe {
            narwhal_ui_orbit_pivot_step(
                &step_req,
                std::mem::size_of::<OrbitPivotStepInput>(),
                &mut step_out,
                std::mem::size_of::<OrbitPivotStepOutput>(),
            )
        },
        0
    );
    let bad_step = OrbitPivotStepInput {
        sensitivity: 0.0,
        ..step_req
    };
    let step_sentinel = step_out;
    assert_eq!(
        unsafe {
            narwhal_ui_orbit_pivot_step(
                &bad_step,
                std::mem::size_of::<OrbitPivotStepInput>(),
                &mut step_out,
                std::mem::size_of::<OrbitPivotStepOutput>(),
            )
        },
        1
    );
    assert_eq!(step_out, step_sentinel);

    let nan_step = OrbitPivotStepInput {
        dx_px: f64::NAN,
        ..step_req
    };
    assert_eq!(
        unsafe {
            narwhal_ui_orbit_pivot_step(
                &nan_step,
                std::mem::size_of::<OrbitPivotStepInput>(),
                &mut step_out,
                std::mem::size_of::<OrbitPivotStepOutput>(),
            )
        },
        1
    );
    let zero_quat = OrbitPivotStepInput {
        view_rotation_wxyz: [0.0; 4],
        ..step_req
    };
    assert_eq!(
        unsafe {
            narwhal_ui_orbit_pivot_step(
                &zero_quat,
                std::mem::size_of::<OrbitPivotStepInput>(),
                &mut step_out,
                std::mem::size_of::<OrbitPivotStepOutput>(),
            )
        },
        1
    );
}
