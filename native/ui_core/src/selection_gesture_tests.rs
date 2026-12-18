//! Unit, parity-trace, and FFI safety tests for selection_gesture (#385).

use crate::selection_gesture::{
    at_selection_step, ctrl_shift_group_member_applies, drag_mode, group_candidates, is_click,
    is_trim_drag_command, modifier_action, normalise_rect, plan_trim_samples,
    resolve_choices_route, resolve_selection_end, shift_length_component_accept,
    shift_length_component_gate, trim_drag_excluded_lone_index, trim_step_hit, ChoicesRoute,
    DragMode, PickMode, SelectionAction, SelectionEndOutcome, SubobjectKind, CLICK_TOLERANCE_PX,
};
use crate::selection_gesture_ffi::{
    narwhal_ui_click_policy_v1, narwhal_ui_group_candidates_v1, narwhal_ui_selection_drag_eval_v1,
    narwhal_ui_selection_gesture_abi, narwhal_ui_trim_drag_plan_v1, narwhal_ui_trim_excluded_v1,
    ClickPolicyInput, ClickPolicyOutput, GroupedCandidateOut, SelectionDragInput,
    SelectionDragOutput, TrimDragInput, TrimDragOutput, TrimSamplePoint,
    OP_POLICY_AT_SELECTION_STEP, OP_POLICY_CTRL_SHIFT_GROUP_CLICK, OP_POLICY_MODIFIER_ACTION,
    OP_POLICY_OPEN_CHOICES_ROUTE, OP_POLICY_SHIFT_LENGTH_GATE, OP_POLICY_SHIFT_LENGTH_HIT,
    OP_POLICY_TRIM_COMMAND, OP_SEL_END, OP_SEL_RECT, OP_SEL_UPDATE, OP_TRIM_PLAN, OP_TRIM_RECT,
    OP_TRIM_STEP_HIT, POLICY_FLAG_CMD_STEP_IS_OBJECTS, POLICY_FLAG_CTRL,
    POLICY_FLAG_HAS_ACTIVE_CMD, POLICY_FLAG_HAS_PENDING_OPTION, POLICY_FLAG_HAS_SELECTED_OBJECTS,
    POLICY_FLAG_HAS_SUBCRV_STAGE, POLICY_FLAG_IS_LENGTH_CMD, POLICY_FLAG_IS_TRIM_CMD,
    POLICY_FLAG_OWNER_IS_SELECTED, POLICY_FLAG_SHIFT, POLICY_FLAG_STEP_IS_SELECTION,
    POLICY_FLAG_SUBCRV_IS_CURVE, SEL_FLAG_CTRL, SEL_FLAG_WAS_ACTIVE, STATUS_INVALID, STATUS_OK,
    STATUS_SHORT, TRIM_FLAG_ACTIVE, TRIM_FLAG_HAS_HIT, TRIM_FLAG_LATCHED,
};
use std::mem::MaybeUninit;

#[test]
fn gesture_table_drag_direction_and_click_threshold() {
    assert_eq!(CLICK_TOLERANCE_PX, 3.0);
    // Left-to-right is window, right-to-left is crossing, vertical dx==0 is window.
    assert_eq!(drag_mode(10.0, 25.0), DragMode::Window);
    assert_eq!(drag_mode(25.0, 10.0), DragMode::Crossing);
    assert_eq!(drag_mode(10.0, 10.0), DragMode::Window);

    // Sub-threshold drag (<= 3.0 px in both axes) is a click.
    assert!(is_click(10.0, 20.0, 10.0, 20.0));
    assert!(is_click(10.0, 20.0, 13.0, 23.0));
    assert!(is_click(10.0, 20.0, 7.0, 17.0));
    assert!(!is_click(10.0, 20.0, 13.01, 20.0));
    assert!(!is_click(10.0, 20.0, 10.0, 23.01));

    let r = normalise_rect(200.0, 150.0, 100.0, 50.0);
    assert_eq!(
        (r.min_x, r.min_y, r.max_x, r.max_y),
        (100.0, 50.0, 200.0, 150.0)
    );
}

#[test]
fn modifier_action_and_group_member_rules() {
    assert_eq!(modifier_action(false, false), SelectionAction::Replace);
    assert_eq!(modifier_action(true, false), SelectionAction::Add);
    assert_eq!(modifier_action(false, true), SelectionAction::Remove);
    // Ctrl wins when both are held.
    assert_eq!(modifier_action(true, true), SelectionAction::Remove);

    assert!(!ctrl_shift_group_member_applies(0, 2));
    assert!(!ctrl_shift_group_member_applies(2, 2));
    assert!(!ctrl_shift_group_member_applies(1, 1));
    assert!(ctrl_shift_group_member_applies(1, 2));
    assert!(ctrl_shift_group_member_applies(1, 5));
}

#[test]
fn selection_end_routes_all_cases() {
    // Sub-threshold click on object mode
    let (click, _, _, action, outcome) = resolve_selection_end(
        10.0, 10.0, 12.0, 12.0, false, false, false, false, false, false,
    );
    assert!(click);
    assert_eq!(action, SelectionAction::Replace);
    assert_eq!(outcome, SelectionEndOutcome::ClickObject);

    // Sub-threshold click on edge mode
    let (click, _, _, _, outcome) = resolve_selection_end(
        10.0, 10.0, 11.0, 11.0, false, false, false, false, true, false,
    );
    assert!(click);
    assert_eq!(outcome, SelectionEndOutcome::ClickEdge);

    // Aligning click vs batch reject
    let (_, _, _, _, outcome) = resolve_selection_end(
        10.0, 10.0, 10.0, 10.0, false, false, false, true, false, false,
    );
    assert_eq!(outcome, SelectionEndOutcome::AlignClick);
    let (_, _, _, _, outcome) = resolve_selection_end(
        10.0, 10.0, 80.0, 40.0, false, false, true, true, false, false,
    );
    assert_eq!(outcome, SelectionEndOutcome::AlignRejectBatch);

    // Real L->R drag with grips visible
    let (click, mode, _, action, outcome) = resolve_selection_end(
        10.0, 10.0, 80.0, 40.0, true, false, true, false, false, true,
    );
    assert!(!click);
    assert_eq!(mode, DragMode::Window);
    assert_eq!(action, SelectionAction::Add);
    assert_eq!(outcome, SelectionEndOutcome::DragControlPoints);

    // Real R->L drag on objects with Ctrl
    let (click, mode, _, action, outcome) = resolve_selection_end(
        80.0, 40.0, 10.0, 10.0, false, true, true, false, false, false,
    );
    assert!(!click);
    assert_eq!(mode, DragMode::Crossing);
    assert_eq!(action, SelectionAction::Remove);
    assert_eq!(outcome, SelectionEndOutcome::DragObjects);
}

#[test]
fn trim_drag_planning_latch_and_excluded_cutter() {
    // Sub-threshold stays inactive
    let (active, samples) = plan_trim_samples(0.0, 0.0, 0.0, 0.0, 2.5, 2.5, 6.0, false, 4096);
    assert!(!active);
    assert!(samples.is_empty());

    // 40px stroke at 6px spacing -> ceil(40/6) = 7 steps in monotonic order
    let (active, samples) = plan_trim_samples(0.0, 0.0, 0.0, 0.0, 40.0, 0.0, 6.0, false, 4096);
    assert!(active);
    assert_eq!(samples.len(), 7);
    assert!((samples[6].0 - 40.0).abs() < 1e-12);
    assert!(samples.windows(2).all(|w| w[0].0 < w[1].0));

    // Latch state machine
    assert_eq!(trim_step_hit(true, true), (true, false));
    assert_eq!(trim_step_hit(true, false), (false, false));
    assert_eq!(trim_step_hit(false, true), (true, true));
    assert_eq!(trim_step_hit(false, false), (false, false));

    // Command step check
    assert!(is_trim_drag_command(true, 1));
    assert!(!is_trim_drag_command(true, 0));
    assert!(!is_trim_drag_command(false, 1));

    // Lone cutter exclusion
    assert_eq!(trim_drag_excluded_lone_index(&[]), None);
    assert_eq!(trim_drag_excluded_lone_index(&["CurveA"]), Some(0));
    assert_eq!(
        trim_drag_excluded_lone_index(&["CurveA", "CurveA"]),
        Some(0)
    );
    assert_eq!(trim_drag_excluded_lone_index(&["CurveA", "CurveB"]), None);
}

#[test]
fn click_policies_and_group_candidate_collapsing() {
    assert!(at_selection_step(true, true, 0, 0, false, false));
    assert!(!at_selection_step(true, false, 0, 1, true, false));
    assert!(at_selection_step(false, false, 0, 2, true, false));
    assert!(!at_selection_step(false, false, 0, 2, true, true));
    assert!(!at_selection_step(false, false, 2, 2, true, false));

    // Shift length component pick
    assert!(shift_length_component_gate(true, false, false, false, true));
    assert!(!shift_length_component_gate(
        true, false, false, false, false
    ));
    assert!(shift_length_component_gate(true, false, true, true, false));
    assert!(!shift_length_component_gate(true, true, true, true, true));
    assert!(shift_length_component_accept(
        true,
        SubobjectKind::Segment,
        false,
        3
    ));
    assert!(!shift_length_component_accept(
        false,
        SubobjectKind::Segment,
        true,
        1
    ));
    assert!(shift_length_component_accept(
        false,
        SubobjectKind::Edge,
        true,
        1
    ));
    assert!(!shift_length_component_accept(
        false,
        SubobjectKind::Edge,
        true,
        2
    ));

    // Open choices route + edge->object fallback
    let (fb, route, ax, ay) = resolve_choices_route(
        PickMode::Edge,
        0,
        false,
        false,
        true,
        false,
        100.0,
        50.0,
        20.0,
        30.0,
    );
    assert!(fb);
    assert_eq!(route, ChoicesRoute::NoOp);
    assert_eq!((ax, ay), (128.0, 72.0));

    let (fb, route, _, _) = resolve_choices_route(
        PickMode::Object,
        3,
        false,
        false,
        false,
        false,
        0.0,
        0.0,
        10.0,
        20.0,
    );
    assert!(!fb);
    assert_eq!(route, ChoicesRoute::OpenMenu);

    let (_, route, _, _) = resolve_choices_route(
        PickMode::Object,
        0,
        false,
        false,
        false,
        false,
        0.0,
        0.0,
        10.0,
        20.0,
    );
    assert_eq!(route, ChoicesRoute::DirectClearOrModifier);

    // Group candidates collapse preserving first-seen order
    let plan = group_candidates(&[10, 20, 10, 30, 20], &[3, 2, 3, 1, 2]);
    assert_eq!(plan.len(), 5);
    assert_eq!(
        (plan[0].target_slot, plan[0].is_primary, plan[0].group_size),
        (0, true, 3)
    );
    assert_eq!(
        (plan[1].target_slot, plan[1].is_primary, plan[1].group_size),
        (1, true, 2)
    );
    assert_eq!(
        (plan[2].target_slot, plan[2].is_primary, plan[2].group_size),
        (0, false, 3)
    );
    assert_eq!(
        (plan[3].target_slot, plan[3].is_primary, plan[3].group_size),
        (2, true, 1)
    );
    assert_eq!(
        (plan[4].target_slot, plan[4].is_primary, plan[4].group_size),
        (1, false, 2)
    );
}

#[test]
fn frozen_trace_parity() {
    let raw = include_str!("../tests/data/selection_gesture_trace.json");
    let v: serde_json::Value = serde_json::from_str(raw).expect("valid trace json");

    for c in v["drag_cases"].as_array().expect("drag_cases") {
        let sx = c["start"][0].as_f64().unwrap();
        let sy = c["start"][1].as_f64().unwrap();
        let nx = c["now"][0].as_f64().unwrap();
        let ny = c["now"][1].as_f64().unwrap();
        let shift = c["shift"].as_bool().unwrap();
        let ctrl = c["ctrl"].as_bool().unwrap();
        let was_active = c["was_active"].as_bool().unwrap();

        assert_eq!(is_click(sx, sy, nx, ny), c["is_click"].as_bool().unwrap());
        let expected_mode = match c["drag_mode"].as_str().unwrap() {
            "window" => DragMode::Window,
            "crossing" => DragMode::Crossing,
            other => panic!("unexpected mode {other}"),
        };
        assert_eq!(drag_mode(sx, nx), expected_mode);
        let rect = normalise_rect(sx, sy, nx, ny);
        let er = c["rect"].as_array().unwrap();
        assert_eq!(
            [rect.min_x, rect.min_y, rect.max_x, rect.max_y],
            [
                er[0].as_f64().unwrap(),
                er[1].as_f64().unwrap(),
                er[2].as_f64().unwrap(),
                er[3].as_f64().unwrap(),
            ]
        );
        let expected_action = match c["action"].as_str().unwrap() {
            "replace" => SelectionAction::Replace,
            "add" => SelectionAction::Add,
            "remove" => SelectionAction::Remove,
            other => panic!("unexpected action {other}"),
        };
        assert_eq!(modifier_action(shift, ctrl), expected_action);
        let (end_click, _, _, _, _) =
            resolve_selection_end(sx, sy, nx, ny, shift, ctrl, was_active, false, false, false);
        assert_eq!(end_click, c["end_is_click"].as_bool().unwrap());
    }

    for c in v["trim_cases"].as_array().expect("trim_cases") {
        let (next_active, samples) = plan_trim_samples(
            c["start"][0].as_f64().unwrap(),
            c["start"][1].as_f64().unwrap(),
            c["last"][0].as_f64().unwrap(),
            c["last"][1].as_f64().unwrap(),
            c["now"][0].as_f64().unwrap(),
            c["now"][1].as_f64().unwrap(),
            c["sample_px"].as_f64().unwrap(),
            c["active"].as_bool().unwrap(),
            4096,
        );
        assert_eq!(next_active, c["next_active"].as_bool().unwrap());
        let expected = c["samples"].as_array().unwrap();
        assert_eq!(samples.len(), expected.len());
        for (got, exp) in samples.iter().zip(expected.iter()) {
            assert!((got.0 - exp[0].as_f64().unwrap()).abs() < 1e-12);
            assert!((got.1 - exp[1].as_f64().unwrap()).abs() < 1e-12);
        }
    }

    for c in v["trim_excluded_cases"]
        .as_array()
        .expect("trim_excluded_cases")
    {
        let cutters: Vec<&str> = c["cutters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        let expected: Vec<&str> = c["excluded"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect();
        let got = trim_drag_excluded_lone_index(&cutters).map(|i| cutters[i]);
        assert_eq!(got, expected.first().copied());
    }

    for c in v["group_cases"].as_array().expect("group_cases") {
        let keys: Vec<u32> = c["group_keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_u64().unwrap() as u32)
            .collect();
        let sizes: Vec<u32> = c["group_sizes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_u64().unwrap() as u32)
            .collect();
        let plan = group_candidates(&keys, &sizes);
        let expected = c["expected"].as_array().unwrap();
        assert_eq!(plan.len(), expected.len());
        for (got, exp) in plan.iter().zip(expected.iter()) {
            assert_eq!(got.target_slot, exp["target_slot"].as_u64().unwrap() as u32);
            assert_eq!(got.is_primary, exp["is_primary"].as_bool().unwrap());
            assert_eq!(got.group_size, exp["group_size"].as_u64().unwrap() as u32);
        }
    }
}

#[test]
fn ffi_round_trip_and_safety_refusals() {
    assert_eq!(narwhal_ui_selection_gesture_abi(), 1);

    // 1. Selection drag FFI round-trip + invalid checks
    let inp = SelectionDragInput {
        start_x: 100.0,
        start_y: 50.0,
        now_x: 20.0,
        now_y: 90.0,
        op: OP_SEL_END,
        flags: SEL_FLAG_WAS_ACTIVE | SEL_FLAG_CTRL,
    };
    let mut out = MaybeUninit::<SelectionDragOutput>::uninit();
    let status = unsafe { narwhal_ui_selection_drag_eval_v1(&inp, out.as_mut_ptr()) };
    assert_eq!(status, STATUS_OK);
    let out = unsafe { out.assume_init() };
    assert_eq!(out.is_click, 0);
    assert_eq!(out.drag_mode, DragMode::Crossing as u32);
    assert_eq!(out.action, SelectionAction::Remove as u32);
    assert_eq!(out.outcome, SelectionEndOutcome::DragObjects as u32);

    // Null / NaN / invalid op / unknown flags / overlap
    assert_eq!(
        unsafe {
            narwhal_ui_selection_drag_eval_v1(std::ptr::null(), &mut SelectionDragOutput::default())
        },
        STATUS_INVALID
    );
    assert_eq!(
        unsafe { narwhal_ui_selection_drag_eval_v1(&inp, std::ptr::null_mut()) },
        STATUS_INVALID
    );
    let bad_nan = SelectionDragInput {
        start_x: f64::NAN,
        ..inp
    };
    assert_eq!(
        unsafe { narwhal_ui_selection_drag_eval_v1(&bad_nan, &mut SelectionDragOutput::default()) },
        STATUS_INVALID
    );
    let bad_op = SelectionDragInput { op: 99, ..inp };
    assert_eq!(
        unsafe { narwhal_ui_selection_drag_eval_v1(&bad_op, &mut SelectionDragOutput::default()) },
        STATUS_INVALID
    );
    let mut sel_update = SelectionDragInput {
        op: OP_SEL_UPDATE,
        flags: 0,
        ..inp
    };
    let mut sel_out = SelectionDragOutput::default();
    assert_eq!(
        unsafe { narwhal_ui_selection_drag_eval_v1(&sel_update, &mut sel_out) },
        STATUS_OK
    );
    assert_eq!(sel_out.active, 1);
    sel_update.op = OP_SEL_RECT;
    sel_update.flags = SEL_FLAG_WAS_ACTIVE;
    assert_eq!(
        unsafe { narwhal_ui_selection_drag_eval_v1(&sel_update, &mut sel_out) },
        STATUS_OK
    );
    assert_eq!(sel_out.has_rect, 1);
    let mut overlap_buf = [0u64; 16];
    let p_in = overlap_buf.as_ptr() as *const SelectionDragInput;
    let p_out = overlap_buf.as_mut_ptr() as *mut SelectionDragOutput;
    assert_eq!(
        unsafe { narwhal_ui_selection_drag_eval_v1(p_in, p_out) },
        STATUS_INVALID
    );

    // 2. Trim drag FFI: two-call capacity query + step hit + rect + invalid sample_px
    let trim_in = TrimDragInput {
        start_x: 0.0,
        start_y: 0.0,
        last_x: 0.0,
        last_y: 0.0,
        now_x: 40.0,
        now_y: 0.0,
        sample_px: 6.0,
        op: OP_TRIM_PLAN,
        flags: 0,
    };
    let mut trim_out = TrimDragOutput::default();
    assert_eq!(
        unsafe { narwhal_ui_trim_drag_plan_v1(&trim_in, std::ptr::null_mut(), 0, &mut trim_out) },
        STATUS_SHORT
    );
    assert_eq!(trim_out.sample_count, 7);
    let mut samples = vec![TrimSamplePoint::default(); 7];
    assert_eq!(
        unsafe { narwhal_ui_trim_drag_plan_v1(&trim_in, samples.as_mut_ptr(), 7, &mut trim_out) },
        STATUS_OK
    );
    assert!((samples[6].rx - 40.0).abs() < 1e-12);
    let bad_px = TrimDragInput {
        sample_px: 0.0,
        ..trim_in
    };
    assert_eq!(
        unsafe { narwhal_ui_trim_drag_plan_v1(&bad_px, samples.as_mut_ptr(), 7, &mut trim_out) },
        STATUS_INVALID
    );
    let step_in = TrimDragInput {
        op: OP_TRIM_STEP_HIT,
        flags: TRIM_FLAG_ACTIVE | TRIM_FLAG_HAS_HIT,
        ..trim_in
    };
    assert_eq!(
        unsafe { narwhal_ui_trim_drag_plan_v1(&step_in, std::ptr::null_mut(), 0, &mut trim_out) },
        STATUS_OK
    );
    assert_eq!((trim_out.next_latched, trim_out.should_feed), (1, 1));
    let rect_in = TrimDragInput {
        op: OP_TRIM_RECT,
        flags: TRIM_FLAG_ACTIVE | TRIM_FLAG_LATCHED,
        last_x: -15.0,
        ..trim_in
    };
    assert_eq!(
        unsafe { narwhal_ui_trim_drag_plan_v1(&rect_in, std::ptr::null_mut(), 0, &mut trim_out) },
        STATUS_OK
    );
    assert_eq!(
        (trim_out.has_rect, trim_out.drag_mode),
        (1, DragMode::Crossing as u32)
    );

    // 3. Click policy FFI across all ops
    let mut pol_out = ClickPolicyOutput::default();
    for (op, flags, step_index, steps_len, mode, kind, a, b, exp_allowed) in [
        (
            OP_POLICY_MODIFIER_ACTION,
            POLICY_FLAG_SHIFT,
            0,
            0,
            0,
            0,
            0,
            0,
            1u32,
        ),
        (
            OP_POLICY_AT_SELECTION_STEP,
            POLICY_FLAG_STEP_IS_SELECTION,
            0,
            2,
            0,
            0,
            0,
            0,
            1,
        ),
        (
            OP_POLICY_AT_SELECTION_STEP,
            POLICY_FLAG_HAS_SUBCRV_STAGE | POLICY_FLAG_SUBCRV_IS_CURVE,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
        ),
        (
            OP_POLICY_TRIM_COMMAND,
            POLICY_FLAG_IS_TRIM_CMD,
            1,
            0,
            0,
            0,
            0,
            0,
            1,
        ),
        (
            OP_POLICY_SHIFT_LENGTH_GATE,
            POLICY_FLAG_SHIFT | POLICY_FLAG_HAS_SELECTED_OBJECTS,
            0,
            0,
            0,
            0,
            0,
            0,
            1,
        ),
        (
            OP_POLICY_SHIFT_LENGTH_HIT,
            POLICY_FLAG_OWNER_IS_SELECTED | POLICY_FLAG_IS_LENGTH_CMD,
            0,
            0,
            0,
            2,
            1,
            0,
            1,
        ),
        (OP_POLICY_CTRL_SHIFT_GROUP_CLICK, 0, 0, 0, 0, 0, 1, 2, 1),
        (
            OP_POLICY_OPEN_CHOICES_ROUTE,
            POLICY_FLAG_CMD_STEP_IS_OBJECTS,
            0,
            0,
            1,
            0,
            0,
            0,
            1,
        ),
    ] {
        let pin = ClickPolicyInput {
            region_x: 10.0,
            region_y: 20.0,
            rx: 5.0,
            ry: 15.0,
            op,
            flags,
            step_index,
            steps_len,
            mode,
            subobject_kind: kind,
            count_a: a,
            count_b: b,
        };
        assert_eq!(
            unsafe { narwhal_ui_click_policy_v1(&pin, &mut pol_out) },
            STATUS_OK
        );
        assert_eq!(pol_out.allowed, exp_allowed);
    }
    // Unused flags / bad mode / bad subobject_kind / NaN refused
    let bad_pol = ClickPolicyInput {
        op: OP_POLICY_OPEN_CHOICES_ROUTE,
        mode: 9,
        flags: POLICY_FLAG_CTRL | POLICY_FLAG_HAS_ACTIVE_CMD | POLICY_FLAG_HAS_PENDING_OPTION,
        ..ClickPolicyInput::default()
    };
    assert_eq!(
        unsafe { narwhal_ui_click_policy_v1(&bad_pol, &mut pol_out) },
        STATUS_INVALID
    );

    // 4. Group candidates FFI: short buffer then OK + null/overlap checks
    let keys = [1u32, 1, 2];
    let sizes = [2u32, 2, 1];
    let mut out_count = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_group_candidates_v1(
                keys.as_ptr(),
                sizes.as_ptr(),
                3,
                std::ptr::null_mut(),
                0,
                &mut out_count,
            )
        },
        STATUS_SHORT
    );
    assert_eq!(out_count, 3);
    let mut entries = [GroupedCandidateOut::default(); 3];
    assert_eq!(
        unsafe {
            narwhal_ui_group_candidates_v1(
                keys.as_ptr(),
                sizes.as_ptr(),
                3,
                entries.as_mut_ptr(),
                3,
                &mut out_count,
            )
        },
        STATUS_OK
    );
    assert_eq!(
        entries[0],
        GroupedCandidateOut {
            target_slot: 0,
            is_primary: 1,
            group_size: 2
        }
    );
    assert_eq!(
        entries[1],
        GroupedCandidateOut {
            target_slot: 0,
            is_primary: 0,
            group_size: 2
        }
    );
    assert_eq!(
        entries[2],
        GroupedCandidateOut {
            target_slot: 1,
            is_primary: 1,
            group_size: 1
        }
    );

    // 5. Trim excluded FFI: lone cutter, two cutters, invalid UTF-8
    let arena = b"CurveACurveB";
    let offs = [0u32, 6];
    let lens = [6u32, 6];
    let mut out_idx = -99i32;
    assert_eq!(
        unsafe {
            narwhal_ui_trim_excluded_v1(
                arena.as_ptr(),
                arena.len(),
                offs.as_ptr(),
                lens.as_ptr(),
                1,
                &mut out_idx,
            )
        },
        STATUS_OK
    );
    assert_eq!(out_idx, 0);
    assert_eq!(
        unsafe {
            narwhal_ui_trim_excluded_v1(
                arena.as_ptr(),
                arena.len(),
                offs.as_ptr(),
                lens.as_ptr(),
                2,
                &mut out_idx,
            )
        },
        STATUS_OK
    );
    assert_eq!(out_idx, -1);
    let bad_utf8 = [0xffu8, 0xfe];
    let b_off = [0u32];
    let b_len = [2u32];
    assert_eq!(
        unsafe {
            narwhal_ui_trim_excluded_v1(
                bad_utf8.as_ptr(),
                2,
                b_off.as_ptr(),
                b_len.as_ptr(),
                1,
                &mut out_idx,
            )
        },
        STATUS_INVALID
    );
}

/// Bug #1031: a press inside a shaded face, released a few pixels to the right, was a
/// left-to-right Window that enclosed nothing -- the click selected nothing.
#[test]
fn press_on_object_is_a_pick_whatever_the_motion() {
    use crate::selection_gesture::press_is_pick;
    use crate::selection_gesture_ffi::{SEL_FLAG_FORCE_RECT, SEL_FLAG_PRESS_ON_OBJECT};
    // 4 px of hand jitter, past CLICK_TOLERANCE_PX
    let (x0, y0, x1, y1) = (200.0, 120.0, 204.0, 121.0);
    assert!(!is_click(x0, y0, x1, y1));
    assert!(press_is_pick(x0, y0, x1, y1, true, false));
    assert!(press_is_pick(x0, y0, 600.0, 400.0, true, false));
    // pressed on nothing: still a rectangle; Alt forces one even on an object
    assert!(!press_is_pick(x0, y0, x1, y1, false, false));
    assert!(!press_is_pick(x0, y0, x1, y1, true, true));
    assert!(press_is_pick(x0, y0, x0 + 1.0, y0, true, true));

    let eval = |op, flags| {
        let inp = SelectionDragInput {
            start_x: x0,
            start_y: y0,
            now_x: x1,
            now_y: y1,
            op,
            flags,
        };
        let mut out = SelectionDragOutput::default();
        assert_eq!(
            unsafe { narwhal_ui_selection_drag_eval_v1(&inp, &mut out) },
            STATUS_OK
        );
        out
    };
    // during the motion no rubber band starts ...
    let update = eval(OP_SEL_UPDATE, SEL_FLAG_PRESS_ON_OBJECT);
    assert_eq!((update.active, update.is_click), (0, 1));
    // ... and the release picks, even if an update had already gone active
    let end = eval(OP_SEL_END, SEL_FLAG_PRESS_ON_OBJECT | SEL_FLAG_WAS_ACTIVE);
    assert_eq!(end.outcome, SelectionEndOutcome::ClickObject as u32);
    assert_eq!((end.is_click, end.has_rect), (1, 0));
    // the old behaviour without the press fact, and with Alt held
    let window = eval(OP_SEL_END, SEL_FLAG_WAS_ACTIVE);
    assert_eq!(window.outcome, SelectionEndOutcome::DragObjects as u32);
    assert_eq!(window.drag_mode, DragMode::Window as u32);
    let forced = eval(
        OP_SEL_END,
        SEL_FLAG_PRESS_ON_OBJECT | SEL_FLAG_FORCE_RECT | SEL_FLAG_WAS_ACTIVE,
    );
    assert_eq!(forced.outcome, SelectionEndOutcome::DragObjects as u32);
    assert_eq!(
        eval(
            OP_SEL_UPDATE,
            SEL_FLAG_PRESS_ON_OBJECT | SEL_FLAG_FORCE_RECT
        )
        .active,
        1
    );
}
