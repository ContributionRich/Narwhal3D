//! Unit, frozen-parity, independent closed-form, and FFI MaybeUninit soundness tests
//! for `navigation`, `view_math`, and `navigation_ffi` (#367).
//!
//! Frozen parity trace provenance:
//! - Base commit: `ae1327c4f2d8fa905774a6756c76e24d6a80d714`
//! - Captured from `narwhal3d/navigate.py` and `narwhal3d/views.py` prior to retirement.

use crate::navigation::{
    blender_op, is_implemented, is_rmb_competitor, mmb_action, mmb_message, rmb_action,
    rmb_move_step, rmb_release_action, scroll_action, validate_context_menu_delay_ms, BlenderOp,
    MmbMode, NavAction, RmbOutcome, DEFAULT_CONTEXT_MENU_DELAY_MS_F64, MOD_ALT, MOD_CTRL,
    MOD_SHIFT, RMB_DRAG_THRESHOLD_PX,
};
use crate::navigation_ffi::{
    narwhal_ui_nav_abi, narwhal_ui_nav_is_competitor, narwhal_ui_nav_map,
    narwhal_ui_nav_mmb_message, narwhal_ui_nav_rmb_step, narwhal_ui_nav_tables,
    narwhal_ui_view_math, narwhal_ui_view_scene_extent, NavActionReply, RmbStepReply,
    RmbStepRequest, ViewMathReply, ViewMathRequest, NAV_OP_ACTION_INFO, NAV_OP_MMB_ACTION,
    NAV_OP_RMB_ACTION, NAV_OP_SCROLL_ACTION, RMB_FLAG_DEFAULT_DELAY, RMB_FLAG_DEFAULT_THRESHOLD,
    RMB_STEP_MOVE, RMB_STEP_RELEASE, RMB_STEP_VALIDATE_DELAY, STATUS_ARG, STATUS_OK, STATUS_SHORT,
    VIEW_OP_CLIP_NEEDS_UPDATE, VIEW_OP_CLIP_RANGE, VIEW_OP_ORTHO_PIXSIZE, VIEW_OP_PIXELS_PER_UNIT,
    VIEW_OP_PROJECT_ORTHO, VIEW_OP_QUAT_CLOSE, VIEW_OP_QUAT_TO_LABEL, VIEW_OP_ZOOM_1TO1,
};
use crate::view_math::{
    clip_range_for, clip_range_needs_update, ortho_pixsize, pixels_per_unit_from_points,
    project_ortho_point, quat_close, quat_to_label, scene_extent_from_boxes, zoom_1to1_distance,
    ViewLabel, VIEW_FRONT, VIEW_RIGHT, VIEW_TOP,
};
use std::mem::MaybeUninit;

// ---------------------------------------------------------------------------
// 1. Full RMB mapping table (derived directly from documented input table)
// ---------------------------------------------------------------------------

#[test]
fn rmb_full_documented_table_both_projections() {
    // Expected values derived independently from the documented table in navigate.py:
    // (perspective, ctrl, shift, alt, expected_action)
    let table: [(bool, bool, bool, bool, NavAction); 16] = [
        // Parallel projection
        (false, false, false, false, NavAction::Pan),
        (false, false, false, true, NavAction::Dolly),
        (false, false, true, false, NavAction::Pan),
        (false, false, true, true, NavAction::Tilt),
        (false, true, false, false, NavAction::Zoom),
        (false, true, false, true, NavAction::RotateCamera),
        (false, true, true, false, NavAction::Rotate),
        (false, true, true, true, NavAction::Lens),
        // Perspective projection
        (true, false, false, false, NavAction::Rotate),
        (true, false, false, true, NavAction::Dolly),
        (true, false, true, false, NavAction::Pan),
        (true, false, true, true, NavAction::Tilt),
        (true, true, false, false, NavAction::Zoom),
        (true, true, false, true, NavAction::RotateCamera),
        (true, true, true, false, NavAction::Rotate),
        (true, true, true, true, NavAction::Lens),
    ];
    for (persp, ctrl, shift, alt, expected) in table {
        let mods = (u32::from(ctrl) * MOD_CTRL)
            | (u32::from(shift) * MOD_SHIFT)
            | (u32::from(alt) * MOD_ALT);
        assert_eq!(
            rmb_action(persp, mods),
            expected,
            "persp={persp} ctrl={ctrl} shift={shift} alt={alt}"
        );
    }
}

#[test]
fn blender_op_and_is_implemented_match_contract() {
    let cases = [
        (NavAction::Rotate, BlenderOp::View3dRotate, true),
        (NavAction::Pan, BlenderOp::View3dMove, true),
        (NavAction::Zoom, BlenderOp::View3dZoom, true),
        (NavAction::Dolly, BlenderOp::View3dDolly, true),
        (NavAction::Tilt, BlenderOp::None, false),
        (NavAction::Lens, BlenderOp::None, false),
        (NavAction::RotateCamera, BlenderOp::None, false),
        (NavAction::None, BlenderOp::None, false),
    ];
    for (action, op, imp) in cases {
        assert_eq!(blender_op(action), op);
        assert_eq!(is_implemented(action), imp);
    }
}

#[test]
fn mmb_full_mode_table_and_messages() {
    // Pan: bare=Pan, Shift/Alt=Rotate, Ctrl=Zoom
    assert_eq!(mmb_action(Some(MmbMode::Pan), 0), NavAction::Pan);
    assert_eq!(mmb_action(Some(MmbMode::Pan), MOD_ALT), NavAction::Rotate);
    assert_eq!(mmb_action(Some(MmbMode::Pan), MOD_SHIFT), NavAction::Rotate);
    assert_eq!(mmb_action(Some(MmbMode::Pan), MOD_CTRL), NavAction::Zoom);
    assert_eq!(
        mmb_action(Some(MmbMode::Pan), MOD_CTRL | MOD_SHIFT | MOD_ALT),
        NavAction::Zoom
    );

    // Rotate: bare=Rotate, Shift=Pan, Ctrl=Zoom (Alt ignored)
    assert_eq!(mmb_action(Some(MmbMode::Rotate), 0), NavAction::Rotate);
    assert_eq!(
        mmb_action(Some(MmbMode::Rotate), MOD_ALT),
        NavAction::Rotate
    );
    assert_eq!(mmb_action(Some(MmbMode::Rotate), MOD_SHIFT), NavAction::Pan);
    assert_eq!(mmb_action(Some(MmbMode::Rotate), MOD_CTRL), NavAction::Zoom);

    // Swap pan and zoom: bare=Rotate, Shift=Zoom, Ctrl=Pan
    assert_eq!(
        mmb_action(Some(MmbMode::SwapPanAndZoom), 0),
        NavAction::Rotate
    );
    assert_eq!(
        mmb_action(Some(MmbMode::SwapPanAndZoom), MOD_SHIFT),
        NavAction::Zoom
    );
    assert_eq!(
        mmb_action(Some(MmbMode::SwapPanAndZoom), MOD_CTRL),
        NavAction::Pan
    );
    assert_eq!(
        mmb_action(Some(MmbMode::SwapPanAndZoom), MOD_CTRL | MOD_SHIFT),
        NavAction::Pan
    );

    // Non-view modes and None always return NavAction::None
    for mode in [
        Some(MmbMode::PopupMenu),
        Some(MmbMode::PopupToolbar),
        Some(MmbMode::RunMacro),
        None,
    ] {
        for mods in 0..=7 {
            assert_eq!(mmb_action(mode, mods), NavAction::None);
        }
    }

    assert_eq!(mmb_message("Pan"), None);
    assert_eq!(mmb_message("Rotate"), None);
    assert_eq!(mmb_message("Swap pan and zoom"), None);
    assert_eq!(
        mmb_message("Most-recently used commands popup menu").as_deref(),
        Some("the middle mouse button's 'Most-recently used commands popup menu' mode is not implemented yet (it needs UI we have not built)")
    );
    assert_eq!(
        mmb_message("Popup this Toolbar").as_deref(),
        Some("the middle mouse button's 'Popup this Toolbar' mode is not implemented yet (it needs UI we have not built)")
    );
    assert_eq!(
        mmb_message("Run this Macro").as_deref(),
        Some("the middle mouse button's 'Run this Macro' mode is not implemented yet (it needs UI we have not built)")
    );
    assert_eq!(
        mmb_message("bogus").as_deref(),
        Some("'bogus' is not a supported middle-mouse-button mode")
    );
}

#[test]
fn scroll_action_and_competitors() {
    for mods in 0..=7 {
        let expected = if mods & MOD_ALT != 0 {
            NavAction::Dolly
        } else {
            NavAction::Zoom
        };
        assert_eq!(scroll_action(mods), expected);
    }

    assert!(is_rmb_competitor("Object Mode", "wm.call_menu"));
    assert!(is_rmb_competitor("3D View", "view3d.cursor3d"));
    assert!(is_rmb_competitor("3D View", "transform.translate"));
    assert!(is_rmb_competitor("3D View", "view3d.select_lasso"));
    assert!(!is_rmb_competitor("3D View", "wm.call_menu"));
    assert!(!is_rmb_competitor("Object Mode", "view3d.cursor3d"));
    assert!(!is_rmb_competitor("3D View", "view3d.rotate"));
    assert!(!is_rmb_competitor("", ""));
}

// ---------------------------------------------------------------------------
// 2. Drag threshold & context-menu delay state machine
// ---------------------------------------------------------------------------

#[test]
fn rmb_drag_threshold_and_context_menu_delay() {
    // Frozen parity cases from ae1327c4 + independent boundary checks:
    assert_eq!(
        rmb_release_action(
            0.0,
            0.0,
            DEFAULT_CONTEXT_MENU_DELAY_MS_F64,
            RMB_DRAG_THRESHOLD_PX
        ),
        RmbOutcome::Enter
    );
    assert_eq!(
        rmb_release_action(
            249.9,
            0.0,
            DEFAULT_CONTEXT_MENU_DELAY_MS_F64,
            RMB_DRAG_THRESHOLD_PX
        ),
        RmbOutcome::Enter
    );
    assert_eq!(
        rmb_release_action(
            250.0,
            0.0,
            DEFAULT_CONTEXT_MENU_DELAY_MS_F64,
            RMB_DRAG_THRESHOLD_PX
        ),
        RmbOutcome::Menu
    );
    assert_eq!(
        rmb_release_action(
            500.0,
            4.0,
            DEFAULT_CONTEXT_MENU_DELAY_MS_F64,
            RMB_DRAG_THRESHOLD_PX
        ),
        RmbOutcome::Menu
    );
    // Movement wins over time: a drag NEVER opens the context menu
    assert_eq!(
        rmb_release_action(
            10.0,
            4.001,
            DEFAULT_CONTEXT_MENU_DELAY_MS_F64,
            RMB_DRAG_THRESHOLD_PX
        ),
        RmbOutcome::Drag
    );
    assert_eq!(
        rmb_release_action(
            500.0,
            10.0,
            DEFAULT_CONTEXT_MENU_DELAY_MS_F64,
            RMB_DRAG_THRESHOLD_PX
        ),
        RmbOutcome::Drag
    );
    // delay_ms == 0: stationary click immediately opens context menu (never Enter)
    assert_eq!(
        rmb_release_action(0.0, 0.0, 0.0, RMB_DRAG_THRESHOLD_PX),
        RmbOutcome::Menu
    );
    assert_eq!(
        rmb_release_action(0.0, 4.0, 0.0, RMB_DRAG_THRESHOLD_PX),
        RmbOutcome::Menu
    );
    assert_eq!(
        rmb_release_action(0.0, 4.1, 0.0, RMB_DRAG_THRESHOLD_PX),
        RmbOutcome::Drag
    );

    // Move step tracks max travel distance: (3, 4) -> 5 px > 4 px triggers Drag
    let (m1, o1) = rmb_move_step(100.0, 100.0, 102.0, 102.0, 0.0, 4.0).unwrap();
    assert!((m1 - 8.0_f64.sqrt()).abs() < 1e-12);
    assert_eq!(o1, RmbOutcome::Pending);
    let (m2, o2) = rmb_move_step(100.0, 100.0, 103.0, 104.0, m1, 4.0).unwrap();
    assert!((m2 - 5.0).abs() < 1e-12);
    assert_eq!(o2, RmbOutcome::Drag);
    assert!(rmb_move_step(f64::NAN, 0.0, 0.0, 0.0, 0.0, 4.0).is_none());

    assert_eq!(validate_context_menu_delay_ms(0), Some(0));
    assert_eq!(validate_context_menu_delay_ms(250), Some(250));
    assert_eq!(validate_context_menu_delay_ms(-1), None);
}

#[test]
fn rmb_out_and_back_drag_preserves_max_travel_and_never_clicks() {
    // Press at (100, 100), drag out to (120, 100) (> 4 px), then return to (100, 100).
    // A mutant that drops `prev_moved_px` would reset travel to 0.0 and misclassify as a click.
    let (m_out, o_out) =
        rmb_move_step(100.0, 100.0, 120.0, 100.0, 0.0, RMB_DRAG_THRESHOLD_PX).unwrap();
    assert!((m_out - 20.0).abs() < 1e-12);
    assert_eq!(o_out, RmbOutcome::Drag);

    let (m_back, o_back) =
        rmb_move_step(100.0, 100.0, 100.0, 100.0, m_out, RMB_DRAG_THRESHOLD_PX).unwrap();
    assert!((m_back - 20.0).abs() < 1e-12);
    assert_eq!(o_back, RmbOutcome::Drag);

    // Releasing quickly back at the origin must still classify as Drag, never Enter or Menu.
    assert_eq!(
        rmb_release_action(
            50.0,
            m_back,
            DEFAULT_CONTEXT_MENU_DELAY_MS_F64,
            RMB_DRAG_THRESHOLD_PX
        ),
        RmbOutcome::Drag
    );
    assert_eq!(
        rmb_release_action(
            500.0,
            m_back,
            DEFAULT_CONTEXT_MENU_DELAY_MS_F64,
            RMB_DRAG_THRESHOLD_PX
        ),
        RmbOutcome::Drag
    );
}

// ---------------------------------------------------------------------------
// 3. View math: independent hand-computed closed forms + frozen parity trace
// ---------------------------------------------------------------------------

#[test]
fn quat_to_label_and_sign_invariance() {
    assert_eq!(quat_to_label(VIEW_TOP, false, 1e-3), ViewLabel::Top);
    assert_eq!(quat_to_label(VIEW_FRONT, false, 1e-3), ViewLabel::Front);
    assert_eq!(quat_to_label(VIEW_RIGHT, false, 1e-3), ViewLabel::Right);
    assert_eq!(
        quat_to_label(VIEW_RIGHT, true, 1e-3),
        ViewLabel::Perspective
    );
    assert_eq!(
        quat_to_label([-1.0, 0.0, 0.0, 0.0], false, 1e-3),
        ViewLabel::Top
    );
    #[allow(clippy::approx_constant)]
    let neg_front = [-0.7071, -0.7071, 0.0, 0.0];
    assert_eq!(quat_to_label(neg_front, false, 1e-3), ViewLabel::Front);
    assert_eq!(
        quat_to_label([1.0001, 0.0001, 0.0, 0.0], false, 1e-3),
        ViewLabel::Top
    );
    assert_eq!(
        quat_to_label([0.9, 0.1, 0.1, 0.1], false, 1e-3),
        ViewLabel::Custom
    );
    assert!(quat_close(VIEW_TOP, [-1.0, 0.0, 0.0, 0.0], 1e-9));
    assert!(!quat_close(VIEW_TOP, VIEW_FRONT, 1e-3));
}

#[test]
fn clip_range_for_closed_forms_and_hysteresis() {
    // Hand-computed case 1: d=10, loc=(300,400,0) -> off=500, r=50 -> reach=560
    // end = max(1000, 4*560) = 2240; start = max(1e-5, 0.1, 2240e-6) = 0.1
    let (s, e) = clip_range_for(10.0, [300.0, 400.0, 0.0], 50.0, [0.0, 0.0, 0.0]);
    assert!((s - 0.1).abs() < 1e-12);
    assert!((e - 2240.0).abs() < 1e-12);

    // Hand-computed case 2: d=0 -> clamped to 1e-6, off=0, r=0 -> reach=1e-6
    // end = 1000.0; start = max(1e-5, 1e-8, 1e-3) = 1e-3
    let (s2, e2) = clip_range_for(0.0, [0.0, 0.0, 0.0], 0.0, [0.0, 0.0, 0.0]);
    assert!((s2 - 0.001).abs() < 1e-12);
    assert!((e2 - 1000.0).abs() < 1e-12);

    // Hand-computed case 3 (frozen parity trace from ae1327c4):
    let (s3, e3) = clip_range_for(146.058, [0.0, 0.0, 0.0], 500.0, [0.0, 0.0, 0.0]);
    assert!((s3 - 1.46058).abs() < 1e-12);
    assert!((e3 - 2584.232).abs() < 1e-12);

    // Hysteresis: factor-of-2 band [0.5, 2.0]
    assert!(!clip_range_needs_update(1.0, 1000.0, 0.5, 2000.0));
    assert!(clip_range_needs_update(1.0, 1000.0, 0.49, 1000.0));
    assert!(clip_range_needs_update(1.0, 2001.0, 1.0, 1000.0));
}

#[test]
fn ortho_projection_and_zoom_1to1_closed_forms() {
    // Hand-computed: 1920x1080, 1mm/unit, 96 DPI, 50mm lens, 36mm sensor
    // pixels_per_mm = 96 / 25.4
    // dist = (1920 / (2 * 96 / 25.4)) * (50 / 36) = (1920 * 25.4 / 192) * (50 / 36)
    //      = 254 * 50 / 36 = 12700 / 36 = 352.77777777777777...
    let d = zoom_1to1_distance(1920.0, 1080.0, 1.0, 96.0, 50.0, 36.0).unwrap();
    assert!((d - (12700.0 / 36.0)).abs() < 1e-11);

    // Portrait == landscape (uses max(w, h))
    let d_port = zoom_1to1_distance(1080.0, 1920.0, 1.0, 96.0, 50.0, 36.0).unwrap();
    assert!((d - d_port).abs() < 1e-12);

    // Projecting 25.4 mm (1 inch) at 1:1 distance spans exactly 96 pixels
    let (p0x, p0y) = project_ortho_point([0.0, 0.0, 0.0], 1920.0, 1080.0, d, 50.0, 36.0);
    let (p1x, p1y) = project_ortho_point([25.4, 25.4, 0.0], 1920.0, 1080.0, d, 50.0, 36.0);
    assert!(((p1x - p0x) - 96.0).abs() < 1e-9);
    assert!(((p1y - p0y) - 96.0).abs() < 1e-9);

    // Non-finite & non-positive rejection
    assert!(zoom_1to1_distance(0.0, 1000.0, 1.0, 96.0, 50.0, 36.0).is_none());
    assert!(zoom_1to1_distance(f64::NAN, 1000.0, 1.0, 96.0, 50.0, 36.0).is_none());
    assert!(zoom_1to1_distance(1920.0, 1080.0, 1e308, 96.0, 50.0, 36.0).is_none());
    assert_eq!(ortho_pixsize(1920.0, 1080.0, 1e308, 50.0, 1e308), 0.0);
    assert_eq!(
        project_ortho_point(
            [f64::INFINITY, 0.0, 0.0],
            1920.0,
            1080.0,
            31.494,
            50.0,
            36.0
        ),
        (0.0, 0.0)
    );

    // Pixels per unit & scene extent
    let ppu = pixels_per_unit_from_points([0.0, 0.0, 0.0], [3.0, 4.0, 0.0], 100.0).unwrap();
    assert!((ppu - 20.0).abs() < 1e-12);
    assert!(pixels_per_unit_from_points([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], 100.0).is_none());

    let (center, radius) =
        scene_extent_from_boxes(10.0, &[-20.0, -5.0, 0.0], &[40.0, 15.0, 10.0]).unwrap();
    // Merged lo = [-20, -10, -10], hi = [40, 15, 10]
    assert_eq!(center, [10.0, 2.5, 0.0]);
    let expected_r = 0.5 * (60.0_f64.powi(2) + 25.0_f64.powi(2) + 20.0_f64.powi(2)).sqrt();
    assert!((radius - expected_r).abs() < 1e-12);
}

// ---------------------------------------------------------------------------
// 4. FFI Soundness: MaybeUninit outputs, STATUS_SHORT, STATUS_OK, & overlap
// ---------------------------------------------------------------------------

#[test]
fn ffi_abi_and_maybe_uninit_ok_short_overlap() {
    assert_eq!(narwhal_ui_nav_abi(), 1);

    // MaybeUninit NavActionReply
    let mut nav_out = MaybeUninit::<NavActionReply>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_nav_map(
                NAV_OP_RMB_ACTION,
                0,
                0,
                nav_out.as_mut_ptr(),
                std::mem::size_of::<NavActionReply>(),
            )
        },
        STATUS_OK
    );
    let nav_reply = unsafe { nav_out.assume_init() };
    assert_eq!(nav_reply.action, NavAction::Pan as u32);
    assert_eq!(nav_reply.blender_op, BlenderOp::View3dMove as u32);
    assert_eq!(nav_reply.implemented, 1);

    // Action info & scroll & MMB
    assert_eq!(
        unsafe {
            narwhal_ui_nav_map(
                NAV_OP_SCROLL_ACTION,
                0,
                MOD_ALT,
                nav_out.as_mut_ptr(),
                std::mem::size_of::<NavActionReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(
        unsafe { nav_out.assume_init() }.action,
        NavAction::Dolly as u32
    );
    assert_eq!(
        unsafe {
            narwhal_ui_nav_map(
                NAV_OP_MMB_ACTION,
                MmbMode::SwapPanAndZoom as u32,
                MOD_SHIFT,
                nav_out.as_mut_ptr(),
                std::mem::size_of::<NavActionReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(
        unsafe { nav_out.assume_init() }.action,
        NavAction::Zoom as u32
    );
    assert_eq!(
        unsafe {
            narwhal_ui_nav_map(
                NAV_OP_ACTION_INFO,
                NavAction::Tilt as u32,
                0,
                nav_out.as_mut_ptr(),
                std::mem::size_of::<NavActionReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(unsafe { nav_out.assume_init() }.implemented, 0);

    // Reject bad size / null / bad mods
    assert_eq!(
        unsafe { narwhal_ui_nav_map(NAV_OP_RMB_ACTION, 0, 0, std::ptr::null_mut(), 16) },
        STATUS_ARG
    );
    assert_eq!(
        unsafe { narwhal_ui_nav_map(NAV_OP_RMB_ACTION, 0, 0, nav_out.as_mut_ptr(), 8) },
        STATUS_ARG
    );
    assert_eq!(
        unsafe { narwhal_ui_nav_map(NAV_OP_RMB_ACTION, 2, 0, nav_out.as_mut_ptr(), 16) },
        STATUS_ARG
    );

    // MaybeUninit RmbStepReply + overlap rejection
    let step_req = RmbStepRequest {
        op: RMB_STEP_RELEASE,
        flags: RMB_FLAG_DEFAULT_DELAY | RMB_FLAG_DEFAULT_THRESHOLD,
        delay_ms_int: 0,
        a: 300.0,
        b: 1.0,
        c: 0.0,
        d: 0.0,
        e: 0.0,
        f: 0.0,
    };
    let mut step_out = MaybeUninit::<RmbStepReply>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_nav_rmb_step(
                &step_req,
                std::mem::size_of::<RmbStepRequest>(),
                step_out.as_mut_ptr(),
                std::mem::size_of::<RmbStepReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(
        unsafe { step_out.assume_init() }.outcome,
        RmbOutcome::Menu as u32
    );
    // Overlap: output inside request buffer
    assert_eq!(
        unsafe {
            narwhal_ui_nav_rmb_step(
                &step_req,
                std::mem::size_of::<RmbStepRequest>(),
                &step_req as *const RmbStepRequest as *mut RmbStepReply,
                std::mem::size_of::<RmbStepReply>(),
            )
        },
        STATUS_ARG
    );

    // Validate delay & move ops
    let val_req = RmbStepRequest {
        op: RMB_STEP_VALIDATE_DELAY,
        delay_ms_int: -5,
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_nav_rmb_step(
                &val_req,
                std::mem::size_of::<RmbStepRequest>(),
                step_out.as_mut_ptr(),
                std::mem::size_of::<RmbStepReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(unsafe { step_out.assume_init() }.valid, 0);

    let move_req = RmbStepRequest {
        op: RMB_STEP_MOVE,
        flags: RMB_FLAG_DEFAULT_THRESHOLD,
        a: 10.0,
        b: 20.0,
        c: 13.0,
        d: 24.0,
        e: 0.0,
        f: 999.0, // ignored because RMB_FLAG_DEFAULT_THRESHOLD uses Rust's 4.0 px default
        ..Default::default()
    };
    assert_eq!(
        unsafe {
            narwhal_ui_nav_rmb_step(
                &move_req,
                std::mem::size_of::<RmbStepRequest>(),
                step_out.as_mut_ptr(),
                std::mem::size_of::<RmbStepReply>(),
            )
        },
        STATUS_OK
    );
    assert_eq!(
        unsafe { step_out.assume_init() }.outcome,
        RmbOutcome::Drag as u32
    );
}

#[test]
fn ffi_mmb_message_maybe_uninit_short_ok_and_overlap() {
    let mode = b"Popup this Toolbar";
    let mut needed = MaybeUninit::<usize>::uninit();

    // Sizing query with null buffer -> STATUS_SHORT, writes exact needed length
    assert_eq!(
        unsafe {
            narwhal_ui_nav_mmb_message(
                mode.as_ptr(),
                mode.len(),
                std::ptr::null_mut(),
                0,
                needed.as_mut_ptr(),
            )
        },
        STATUS_SHORT
    );
    let req_len = unsafe { needed.assume_init() };
    assert!(req_len > 20);

    // Too-small buffer with sentinel bytes -> STATUS_SHORT without mutating out_buf
    let mut short_buf = [0xA5_u8; 8];
    assert_eq!(
        unsafe {
            narwhal_ui_nav_mmb_message(
                mode.as_ptr(),
                mode.len(),
                short_buf.as_mut_ptr(),
                short_buf.len(),
                needed.as_mut_ptr(),
            )
        },
        STATUS_SHORT
    );
    assert_eq!(short_buf, [0xA5_u8; 8]);
    assert_eq!(unsafe { needed.assume_init() }, req_len);

    // Exact-size MaybeUninit buffer -> STATUS_OK
    let mut full_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); req_len];
    assert_eq!(
        unsafe {
            narwhal_ui_nav_mmb_message(
                mode.as_ptr(),
                mode.len(),
                full_buf.as_mut_ptr().cast::<u8>(),
                full_buf.len(),
                needed.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    let written = unsafe { std::slice::from_raw_parts(full_buf.as_ptr().cast::<u8>(), req_len) };
    assert_eq!(
        std::str::from_utf8(written).unwrap(),
        "the middle mouse button's 'Popup this Toolbar' mode is not implemented yet (it needs UI we have not built)"
    );

    // Overlap rejection: mode overlaps out_buf (neither shared nor needed mutated)
    let mut shared = *b"Popup this Toolbar";
    let mut sentinel_len: usize = 0xDEAD_BEEF;
    assert_eq!(
        unsafe {
            narwhal_ui_nav_mmb_message(
                shared.as_ptr(),
                shared.len(),
                shared.as_mut_ptr(),
                shared.len(),
                &mut sentinel_len,
            )
        },
        STATUS_ARG
    );
    assert_eq!(&shared, b"Popup this Toolbar");
    assert_eq!(sentinel_len, 0xDEAD_BEEF);

    // Competitor check with MaybeUninit u32 + overlap rejection
    let mut comp = MaybeUninit::<u32>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_nav_is_competitor(
                b"3D View".as_ptr(),
                7,
                b"transform.translate".as_ptr(),
                19,
                comp.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    assert_eq!(unsafe { comp.assume_init() }, 1);
    let mut alias_buf = [0u32; 4];
    assert_eq!(
        unsafe {
            narwhal_ui_nav_is_competitor(
                alias_buf.as_ptr().cast::<u8>(),
                8,
                b"x".as_ptr(),
                1,
                alias_buf.as_mut_ptr(),
            )
        },
        STATUS_ARG
    );
}

#[test]
fn ffi_view_math_and_scene_extent_maybe_uninit_and_overlap() {
    let mut reply = MaybeUninit::<ViewMathReply>::uninit();

    // VIEW_OP_QUAT_CLOSE, VIEW_OP_QUAT_TO_LABEL, VIEW_OP_CLIP_RANGE, VIEW_OP_CLIP_NEEDS_UPDATE,
    // VIEW_OP_ORTHO_PIXSIZE, VIEW_OP_PROJECT_ORTHO, VIEW_OP_ZOOM_1TO1, VIEW_OP_PIXELS_PER_UNIT
    let req_clip = ViewMathRequest {
        op: VIEW_OP_CLIP_RANGE,
        flags: 0,
        v: [10.0, 300.0, 400.0, 0.0, 50.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    };
    assert_eq!(
        unsafe {
            narwhal_ui_view_math(
                &req_clip,
                std::mem::size_of::<ViewMathRequest>(),
                reply.as_mut_ptr(),
                std::mem::size_of::<ViewMathReply>(),
            )
        },
        STATUS_OK
    );
    let r = unsafe { reply.assume_init() };
    assert!((r.out0 - 0.1).abs() < 1e-12);
    assert!((r.out1 - 2240.0).abs() < 1e-12);

    // Overlap rejection on view_math
    assert_eq!(
        unsafe {
            narwhal_ui_view_math(
                &req_clip,
                std::mem::size_of::<ViewMathRequest>(),
                &req_clip as *const ViewMathRequest as *mut ViewMathReply,
                std::mem::size_of::<ViewMathReply>(),
            )
        },
        STATUS_ARG
    );

    // Exercise remaining view_math ops
    for op in [
        VIEW_OP_QUAT_CLOSE,
        VIEW_OP_QUAT_TO_LABEL,
        VIEW_OP_CLIP_NEEDS_UPDATE,
        VIEW_OP_ORTHO_PIXSIZE,
        VIEW_OP_PROJECT_ORTHO,
        VIEW_OP_ZOOM_1TO1,
        VIEW_OP_PIXELS_PER_UNIT,
    ] {
        let req = ViewMathRequest {
            op,
            flags: 0,
            v: [1.0, 0.0, 0.0, 0.0, 1e-3, 50.0, 36.0, 0.0, 1e-3, 0.0],
        };
        assert_eq!(
            unsafe {
                narwhal_ui_view_math(
                    &req,
                    std::mem::size_of::<ViewMathRequest>(),
                    reply.as_mut_ptr(),
                    std::mem::size_of::<ViewMathReply>(),
                )
            },
            STATUS_OK
        );
    }

    // MaybeUninit scene_extent + overlap rejection
    let mins = [-20.0, -5.0, 0.0];
    let maxs = [40.0, 15.0, 10.0];
    let mut out_center = [MaybeUninit::<f64>::uninit(); 3];
    let mut out_radius = MaybeUninit::<f64>::uninit();
    assert_eq!(
        unsafe {
            narwhal_ui_view_scene_extent(
                10.0,
                mins.as_ptr(),
                maxs.as_ptr(),
                1,
                out_center.as_mut_ptr().cast::<f64>(),
                out_radius.as_mut_ptr(),
            )
        },
        STATUS_OK
    );
    let center = unsafe {
        [
            out_center[0].assume_init(),
            out_center[1].assume_init(),
            out_center[2].assume_init(),
        ]
    };
    assert_eq!(center, [10.0, 2.5, 0.0]);
    assert!(unsafe { out_radius.assume_init() } > 30.0);

    // Overlap: out_center aliases out_radius (sentinel bytes untouched)
    let mut shared_out = [123.0_f64, 456.0_f64, 789.0_f64];
    assert_eq!(
        unsafe {
            narwhal_ui_view_scene_extent(
                10.0,
                mins.as_ptr(),
                maxs.as_ptr(),
                1,
                shared_out.as_mut_ptr(),
                shared_out.as_mut_ptr().add(1),
            )
        },
        STATUS_ARG
    );
    assert_eq!(shared_out, [123.0_f64, 456.0_f64, 789.0_f64]);
}

#[test]
fn ffi_nav_tables_maybe_uninit_short_ok_and_overlap() {
    let mut needed = MaybeUninit::<usize>::uninit();
    assert_eq!(
        unsafe { narwhal_ui_nav_tables(std::ptr::null_mut(), 0, needed.as_mut_ptr()) },
        STATUS_SHORT
    );
    let req_len = unsafe { needed.assume_init() };
    assert!(req_len > 100);

    // Too-small buffer with sentinels -> STATUS_SHORT, buffer untouched
    let mut short_buf = [0x5A_u8; 16];
    assert_eq!(
        unsafe {
            narwhal_ui_nav_tables(short_buf.as_mut_ptr(), short_buf.len(), needed.as_mut_ptr())
        },
        STATUS_SHORT
    );
    assert_eq!(short_buf, [0x5A_u8; 16]);

    // Overlap rejection: out_buf overlaps out_len
    let mut overlap_storage = [0xCC_usize; 8];
    assert_eq!(
        unsafe {
            narwhal_ui_nav_tables(
                overlap_storage.as_mut_ptr().cast::<u8>(),
                std::mem::size_of_val(&overlap_storage),
                overlap_storage.as_mut_ptr(),
            )
        },
        STATUS_ARG
    );
    assert_eq!(overlap_storage, [0xCC_usize; 8]);

    // Exact-size MaybeUninit buffer -> STATUS_OK and valid JSON with single-source-of-truth tables
    let mut full: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); req_len];
    assert_eq!(
        unsafe {
            narwhal_ui_nav_tables(full.as_mut_ptr().cast::<u8>(), req_len, needed.as_mut_ptr())
        },
        STATUS_OK
    );
    let bytes = unsafe { std::slice::from_raw_parts(full.as_ptr().cast::<u8>(), req_len) };
    let v: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(v["default_context_menu_delay_ms"], 250);
    assert_eq!(v["rmb_drag_threshold_px"], 4.0);
    assert_eq!(v["default_mmb_mode"], "Pan");
    assert_eq!(v["blender_op"]["rotate"], "view3d.rotate");
    assert!(v["blender_op"]["tilt"].is_null());
    assert_eq!(v["rmb_competitors"].as_array().unwrap().len(), 5);
}
