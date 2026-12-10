use crate::curve_pass::{
    curve_style, screen_segments_for, should_retessellate, CurvePassEngine, FoldCurveInput,
    MeshDensityState, PlanCandidate, RetessCandidate, TickAction, CURVE_DIRTY_FOLD,
    CURVE_FOLD_EVERY_S, CURVE_SETTLE_S, NAV_QUIET_S, RETESS_SLICE_GAP_S,
};
use crate::curve_pass_ffi::{
    narwhal_ui_curve_pass_abi, narwhal_ui_curve_pass_call, narwhal_ui_curve_pass_create,
    narwhal_ui_curve_pass_destroy, OP_DISPLAY_CHANGED, OP_STATS, STATUS_ERR_ARG, STATUS_ERR_HANDLE,
    STATUS_ERR_SHORT, STATUS_OK,
};
use serde_json::{json, Value};
use std::mem::MaybeUninit;

fn identity_mat(offset_x: f64) -> [f64; 16] {
    [
        1.0, 0.0, 0.0, offset_x, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

#[test]
fn fold_policy_thresholds_and_settle_rules() {
    let mut eng = CurvePassEngine::new();
    let names: Vec<String> = (0..70).map(|i| format!("c{i:02}")).collect();
    let curves: Vec<FoldCurveInput> = names
        .iter()
        .enumerate()
        .map(|(i, n)| FoldCurveInput {
            name: n.clone(),
            count: 10,
            layer_rgba: if i < 2 {
                Some([1.0, 0.0, 0.0, 1.0])
            } else {
                None
            },
        })
        .collect();

    // Initial sync must fold (fold_key is None).
    let pf = eng.sync_preflight(Some("doc-1"), None, None);
    assert!(pf.need_hidden);
    assert!(pf.doc_moved);
    eng.set_hidden(&[]);
    eng.reconcile(&names, Some("doc-1".into()));
    let dec = eng.sync_decide(1, pf.doc_moved, 10.0, None).unwrap();
    assert!(dec.should_fold);
    let fold = eng
        .commit_fold(1, &names, &curves, [0.1, 0.2, 0.3], 10.0)
        .unwrap();
    assert_eq!(fold.folds, 1);
    assert_eq!(fold.groups.len(), 2);
    assert_eq!(fold.groups[0].total, 20);
    assert_eq!(fold.groups[1].total, 680);
    eng.commit_plan(&[]);

    // Idle redraw must never fold.
    let pf = eng.sync_preflight(Some("doc-1"), None, None);
    assert!(!pf.need_hidden);
    assert!(!pf.doc_moved);
    let dec = eng.sync_decide(1, false, 15.0, None).unwrap();
    assert!(!dec.should_fold);
    assert!(!dec.needs_plan);

    // Exactly 64 dirty (CURVE_DIRTY_FOLD) must NOT fold even after 10 seconds.
    assert_eq!(CURVE_DIRTY_FOLD, 64);
    assert!(eng.display_changed(&names[..64], false, 20.0));
    let dec = eng.sync_decide(1, false, 30.0, None).unwrap();
    assert!(!dec.should_fold);
    assert!(dec.needs_plan);

    // 65th dirty (> 64) at 30.05: fold_t is 10.0 so now - fold_t > 1.0 -> max-age fold!
    assert!(eng.display_changed(&names[64..65], false, 30.05));
    let dec = eng.sync_decide(1, false, 30.05, None).unwrap();
    assert!(dec.should_fold);
    eng.commit_fold(1, &names, &curves, [0.1, 0.2, 0.3], 30.05)
        .unwrap();
    eng.commit_plan(&[]);

    // Now fold_t == 30.05. Mark 65 dirty at 30.10.
    assert!(eng.display_changed(&names[..65], false, 30.10));
    // At 30.39 (dt == 0.29 < CURVE_SETTLE_S): must NOT fold.
    let dec = eng
        .sync_decide(1, false, 30.10 + CURVE_SETTLE_S - 0.01, None)
        .unwrap();
    assert!(!dec.should_fold);

    // While navigating (user interaction at 30.35, check at 30.50 -> dt=0.40 > 0.30): must NOT fold.
    assert!(eng.note_user_interaction(30.35));
    assert!(eng.navigating(30.50));
    let dec = eng.sync_decide(1, false, 30.50, None).unwrap();
    assert!(!dec.should_fold);

    // Once navigation quiet window elapses (30.35 + 0.25 = 30.60, check at 30.61): MUST fold!
    assert!(!eng.navigating(30.61));
    let dec = eng.sync_decide(1, false, 30.61, None).unwrap();
    assert!(dec.should_fold);
    eng.commit_fold(1, &names, &curves, [0.1, 0.2, 0.3], 30.61)
        .unwrap();

    // Continuous stream of >64 changes: dg_t keeps moving so dt <= 0.3s,
    // but at fold_t + 1.01 > CURVE_FOLD_EVERY_S it MUST fold.
    assert!(eng.display_changed(&names[..65], false, 31.50));
    let dec = eng
        .sync_decide(1, false, 30.61 + CURVE_FOLD_EVERY_S + 0.01, None)
        .unwrap();
    assert!(dec.should_fold);

    // Document-key change with <= 64 dirty does NOT fold; with > 64 dirty folds immediately
    // even while navigating.
    eng.commit_fold(1, &names, &curves, [0.1, 0.2, 0.3], 32.0)
        .unwrap();
    assert!(eng.note_user_interaction(32.05));
    assert!(eng.display_changed(&names[..10], false, 32.05));
    let dec_small_doc = eng.sync_decide(1, true, 32.10, None).unwrap();
    assert!(!dec_small_doc.should_fold);

    assert!(eng.display_changed(&names[..65], false, 32.06));
    let dec_big_doc = eng.sync_decide(1, true, 32.10, None).unwrap();
    assert!(dec_big_doc.should_fold);
}

#[test]
fn plan_segment_subtraction_and_pass_names() {
    let mut eng = CurvePassEngine::new();
    let names = vec!["a".into(), "b".into(), "c".into(), "d".into()];
    let curves = vec![
        FoldCurveInput {
            name: "a".into(),
            count: 10,
            layer_rgba: None,
        },
        FoldCurveInput {
            name: "b".into(),
            count: 15,
            layer_rgba: None,
        },
        FoldCurveInput {
            name: "c".into(),
            count: 20,
            layer_rgba: None,
        },
        FoldCurveInput {
            name: "d".into(),
            count: 5,
            layer_rgba: None,
        },
    ];
    eng.set_hidden(&[]);
    eng.commit_fold(1, &names, &curves, [0.2, 0.2, 0.2], 1.0)
        .unwrap();

    // Mark "b" (offset 10, len 15) as dirty app-drawn, "d" (offset 45, len 5) as removed,
    // and "unknown" (not in ranges) as missing.
    eng.display_changed(&["b".into(), "d".into(), "unknown".into()], true, 2.0);
    let plan = eng.commit_plan(&[
        PlanCandidate {
            name: "b".into(),
            exists: true,
            app_drawn: true,
        },
        PlanCandidate {
            name: "d".into(),
            exists: false,
            app_drawn: false,
        },
        PlanCandidate {
            name: "unknown".into(),
            exists: false,
            app_drawn: false,
        },
    ]);
    assert_eq!(plan.dirty, vec!["b".to_string(), "d".to_string()]);
    // Total 50: exclude [10, 25) and [45, 50) -> remaining [0, 10) and [25, 45).
    assert_eq!(plan.plan.get(&0), Some(&vec![(0, 10), (25, 20)]));

    // pass_names: "d" is no longer present so excluded; "b" is dirty & present so included.
    let present = vec!["a".into(), "b".into(), "c".into()];
    assert_eq!(
        eng.pass_names(&present),
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    );
}

#[test]
fn zoom_retess_math_hysteresis_and_scheduling() {
    // Independently derived: length=10, ppu=100 -> world_tol=0.005, R=10/(2*pi),
    // theta = 2*acos(1 - 0.005/R) ~= 0.158574115 -> ceil(2*pi/theta) = 40.
    assert_eq!(screen_segments_for(10.0, 100.0), 40);
    assert_eq!(screen_segments_for(0.0, 100.0), 1);
    assert_eq!(screen_segments_for(10.0, 0.0), 1);

    // 1.5x hysteresis boundaries.
    assert!(!should_retessellate(100, 149));
    assert!(should_retessellate(100, 150));
    assert!(should_retessellate(150, 100));
    assert!(!should_retessellate(149, 100));
    assert!(should_retessellate(0, 1));

    // Curve style lookup.
    assert_eq!(
        curve_style(Some([1.0, 0.5, 0.0, 1.0]), [0.1, 0.2, 0.3]),
        ([1.0, 0.5, 0.0, 1.0], 1.0)
    );
    assert_eq!(
        curve_style(None, [0.1, 0.2, 0.3]),
        ([0.1, 0.2, 0.3, 1.0], 1.0)
    );

    // Navigation quiet window & wheel over tabs.
    let mut eng = CurvePassEngine::new();
    assert_eq!(eng.note_view_wheel(true, 10.0), Some(false));
    assert!(!eng.navigating(10.0));
    assert_eq!(eng.note_view_wheel(false, 10.0), Some(true));
    assert!(eng.navigating(10.0 + NAV_QUIET_S - 0.001));
    assert!(!eng.navigating(10.0 + NAV_QUIET_S));

    // Zoom arming + multi-slice tick lifecycle.
    let (armed, target) = eng
        .note_view_zoom(
            1001,
            100.0,
            Some((identity_mat(0.0), 10.0, true)),
            Some("d1"),
            20.0,
        )
        .unwrap();
    assert!(armed);
    assert_eq!(target, Some(100.0));

    // While navigating (20.10 < 20.25), tick defers by NAV_QUIET_S.
    assert_eq!(
        eng.retess_tick_begin(Some(&[1001]), Some("d1"), 20.10, None, None, false),
        Some(TickAction::DeferNav(NAV_QUIET_S))
    );

    // After quiet window (20.30), tick requests replan at ppu=100.
    assert_eq!(
        eng.retess_tick_begin(Some(&[1001]), Some("d1"), 20.30, None, None, false),
        Some(TickAction::Replan(100.0))
    );

    let ms1 = MeshDensityState::new(1, 1, 10, Some(0.1));
    let ms2 = MeshDensityState::new(2, 2, 10, Some(0.1));
    let q = eng
        .retess_plan_queue(
            100.0,
            Some("d1".into()),
            true,
            true,
            true,
            &[
                RetessCandidate {
                    name: "vis".into(),
                    length: 10.0,
                    visible: true,
                    display_tol: 0.1,
                    mesh_state: ms1,
                },
                RetessCandidate {
                    name: "off".into(),
                    length: 10.0,
                    visible: false,
                    display_tol: 0.1,
                    mesh_state: ms2,
                },
            ],
        )
        .unwrap();
    assert_eq!(q.queue.len(), 1);
    assert_eq!(q.queue[0].name, "vis");
    assert_eq!(q.deferred, vec!["off".to_string()]);

    // Partial slice -> RETESS_SLICE_GAP_S; completed slice -> None.
    assert_eq!(
        eng.retess_tick_finish(1, Some("d1".into()), false),
        Some(RETESS_SLICE_GAP_S)
    );
    assert_eq!(eng.retess_tick_finish(0, Some("d1".into()), false), None);

    // Small zoom (105 < 1.1x) with NO view motion -> does NOT arm even though deferred=1.
    let (armed_same, _) = eng
        .note_view_zoom(
            1001,
            105.0,
            Some((identity_mat(0.0), 10.0, true)),
            Some("d1"),
            21.0,
        )
        .unwrap();
    assert!(!armed_same);

    // Pan (offset_x=1.0) with deferred=1 -> ARMS!
    let (armed_pan, _) = eng
        .note_view_zoom(
            1001,
            105.0,
            Some((identity_mat(1.0), 10.0, true)),
            Some("d1"),
            22.0,
        )
        .unwrap();
    assert!(armed_pan);

    // Density invalidation on mesh UID mismatch.
    eng.record_density("vis".into(), 40, ms1);
    assert_eq!(eng.recorded_density("vis", ms1), Some(40));
    let ms1_changed = MeshDensityState::new(1, 99, 10, Some(0.1));
    assert_eq!(eng.recorded_density("vis", ms1_changed), None);
    // Evicted after mismatch.
    assert_eq!(eng.recorded_density("vis", ms1), None);
}

#[test]
fn parity_against_frozen_pre_retirement_python_fixture() {
    let raw = include_str!("../tests/data/curve_pass_golden.json");
    let golden: Value = serde_json::from_str(raw).expect("valid golden fixture JSON");

    // Replay Scenario 1: Curve pass fold/dirty policy
    let mut eng = CurvePassEngine::new();
    let names: Vec<String> = (0..70).map(|i| format!("c{i:02}")).collect();
    let curves: Vec<FoldCurveInput> = names
        .iter()
        .enumerate()
        .map(|(i, n)| FoldCurveInput {
            name: n.clone(),
            count: 10,
            layer_rgba: if i < 2 {
                Some([1.0, 0.0, 0.0, 1.0])
            } else {
                None
            },
        })
        .collect();
    let sync_step = |eng: &mut CurvePassEngine, now: f64| {
        let pf = eng.sync_preflight(Some("doc-1"), None, None);
        if pf.need_hidden {
            eng.set_hidden(&[]);
        }
        if pf.doc_moved {
            eng.reconcile(&names, Some("doc-1".into()));
        }
        let dec = eng.sync_decide(1, pf.doc_moved, now, None).unwrap();
        if dec.should_fold {
            eng.commit_fold(1, &names, &curves, [0.1, 0.2, 0.3], now)
                .unwrap();
            eng.commit_plan(&[]);
        } else if dec.needs_plan {
            let cands: Vec<PlanCandidate> = dec
                .changed_names
                .into_iter()
                .map(|n| PlanCandidate {
                    name: n,
                    exists: true,
                    app_drawn: true,
                })
                .collect();
            eng.commit_plan(&cands);
        }
        let s = eng.stats(0, 0);
        json!({
            "folds": s.folds,
            "builds": s.builds,
            "dirty": s.dirty,
            "static": s.static_count,
            "groups": s.groups,
            "hidden": s.hidden,
            "errors": s.errors,
        })
    };

    let cp = &golden["curve_pass"];
    assert_eq!(sync_step(&mut eng, 10.0), cp["initial"]);
    assert_eq!(
        eng.pass_names(&names).len() as u64,
        cp["initial_names_count"].as_u64().unwrap()
    );
    assert_eq!(sync_step(&mut eng, 10.5), cp["idle"]);

    eng.display_changed(&names[..64], false, 11.0);
    assert_eq!(sync_step(&mut eng, 13.0), cp["dirty_64"]);

    eng.display_changed(&names[64..65], false, 13.05);
    assert_eq!(sync_step(&mut eng, 13.05), cp["max_age_fold"]);

    eng.display_changed(&names[..65], false, 13.10);
    assert_eq!(sync_step(&mut eng, 13.35), cp["before_settle"]);

    eng.note_user_interaction(13.45);
    assert_eq!(sync_step(&mut eng, 13.50), cp["while_nav"]);

    assert_eq!(sync_step(&mut eng, 13.75), cp["after_settle"]);

    eng.display_changed(&names[0..1], false, 14.0);
    sync_step(&mut eng, 14.0);
    let plan_json: Value = json!({
        "0": eng.plan.get(&0).unwrap().iter().map(|&(a, c)| json!([a, c])).collect::<Vec<_>>()
    });
    assert_eq!(plan_json, cp["plan_after_c00_dirty"]);

    // Replay Scenario 2: Zoom re-tessellation scheduling & queue
    let zr = &golden["zoom_retess"];
    eng.forget_densities();
    let mut arms = 0u64;
    let (a1, _) = eng
        .note_view_zoom(
            1001,
            100.0,
            Some((identity_mat(0.0), 10.0, true)),
            Some("doc-1"),
            20.0,
        )
        .unwrap();
    if a1 {
        arms += 1;
    }
    assert_eq!(arms, zr["arm_initial"].as_u64().unwrap());

    eng.armed = false;
    eng.done_doc = Some("doc-1".into());
    eng.done_ppu = Some(100.0);
    eng.done_deferred = 1;
    eng.done_moved = Some(20.0);

    let (a2, _) = eng
        .note_view_zoom(
            1001,
            105.0,
            Some((identity_mat(0.0), 10.0, true)),
            Some("doc-1"),
            21.0,
        )
        .unwrap();
    if a2 {
        arms += 1;
    }
    assert_eq!(arms, zr["arm_small_same_view"].as_u64().unwrap());

    let (a3, _) = eng
        .note_view_zoom(
            1001,
            105.0,
            Some((identity_mat(1.0), 10.0, true)),
            Some("doc-1"),
            22.0,
        )
        .unwrap();
    if a3 {
        arms += 1;
    }
    assert_eq!(arms, zr["arm_deferred_pan"].as_u64().unwrap());

    let cands = vec![
        RetessCandidate {
            name: "on_coarse".into(),
            length: 10.0,
            visible: true,
            display_tol: 0.1,
            mesh_state: MeshDensityState::new(1, 1, 10, Some(0.1)),
        },
        RetessCandidate {
            name: "on_dense".into(),
            length: 10.0,
            visible: true,
            display_tol: 0.001,
            mesh_state: MeshDensityState::new(2, 2, 50, Some(0.001)),
        },
        RetessCandidate {
            name: "off_coarse".into(),
            length: 10.0,
            visible: false,
            display_tol: 0.1,
            mesh_state: MeshDensityState::new(3, 3, 10, Some(0.1)),
        },
        RetessCandidate {
            name: "on_ok".into(),
            length: 10.0,
            visible: true,
            display_tol: 0.001,
            mesh_state: MeshDensityState::new(4, 4, 20, Some(0.001)),
        },
    ];
    eng.record_density(
        "on_dense".into(),
        500,
        MeshDensityState::new(2, 2, 50, Some(0.001)),
    );
    let q_live = eng
        .retess_plan_queue(100.0, Some("doc-1".into()), true, true, false, &cands)
        .unwrap();
    let q_live_json: Value = q_live
        .queue
        .iter()
        .map(|it| json!([it.prio, it.name, it.want]))
        .collect();
    assert_eq!(q_live_json, zr["queue_live"]);
    assert_eq!(json!(q_live.deferred), zr["deferred_live"]);

    let q_full = eng
        .retess_plan_queue(100.0, Some("doc-1".into()), true, false, false, &cands)
        .unwrap();
    let q_full_json: Value = q_full
        .queue
        .iter()
        .map(|it| json!([it.prio, it.name, it.want]))
        .collect();
    assert_eq!(q_full_json, zr["queue_full"]);
}

#[test]
fn ffi_maybe_uninit_err_short_ok_and_overlap_rejection() {
    assert_eq!(narwhal_ui_curve_pass_abi(), 1);

    // Null handle_out rejected.
    assert_eq!(
        unsafe { narwhal_ui_curve_pass_create(std::ptr::null_mut()) },
        STATUS_ERR_ARG
    );

    let mut handle_uninit = MaybeUninit::<u64>::uninit();
    assert_eq!(
        unsafe { narwhal_ui_curve_pass_create(handle_uninit.as_mut_ptr()) },
        STATUS_OK
    );
    let handle = unsafe { handle_uninit.assume_init() };
    assert_ne!(handle, 0);

    // ERR_SHORT with uninitialized output buffer must report exact size and NOT mutate state.
    let payload = br#"{"names":["c0"],"removed":false,"now":5.0}"#;
    let mut small_out = [MaybeUninit::<u8>::uninit(); 4];
    let mut req_uninit = MaybeUninit::<usize>::uninit();
    let st = unsafe {
        narwhal_ui_curve_pass_call(
            handle,
            OP_DISPLAY_CHANGED,
            payload.as_ptr(),
            payload.len(),
            small_out.as_mut_ptr().cast::<u8>(),
            small_out.len(),
            req_uninit.as_mut_ptr(),
        )
    };
    assert_eq!(st, STATUS_ERR_SHORT);
    let needed = unsafe { req_uninit.assume_init() };
    assert!(needed > 4);

    // Verify state was NOT mutated on ERR_SHORT (serial is still 0 via OP_STATS / next display_changed).
    let mut ok_out = vec![MaybeUninit::<u8>::uninit(); needed];
    let mut req2 = MaybeUninit::<usize>::uninit();
    let st2 = unsafe {
        narwhal_ui_curve_pass_call(
            handle,
            OP_DISPLAY_CHANGED,
            payload.as_ptr(),
            payload.len(),
            ok_out.as_mut_ptr().cast::<u8>(),
            ok_out.len(),
            req2.as_mut_ptr(),
        )
    };
    assert_eq!(st2, STATUS_OK);
    let written = unsafe { req2.assume_init() };
    assert_eq!(written, needed);
    let bytes: Vec<u8> = ok_out[..written]
        .iter()
        .map(|b| unsafe { b.assume_init() })
        .collect();
    let parsed: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(parsed["serial"], 1);

    // Overlap rejection: input vs output, input vs required, output vs required.
    // Use an aligned buffer and verify sentinel in `required` is untouched on overlap!
    let mut shared = [0usize; 16];
    let shared_bytes = shared.as_mut_ptr().cast::<u8>();
    let sentinel = 0xDEAD_BEEFusize;

    // 1) input overlaps output
    let mut req_sep = sentinel;
    let st_in_out = unsafe {
        narwhal_ui_curve_pass_call(
            handle,
            OP_STATS,
            shared_bytes,
            8,
            shared_bytes.add(4),
            16,
            &mut req_sep,
        )
    };
    assert_eq!(st_in_out, STATUS_ERR_ARG);
    assert_eq!(req_sep, sentinel);

    // 2) input overlaps required
    shared[0] = sentinel;
    let mut out_sep = [MaybeUninit::<u8>::uninit(); 64];
    let st_in_req = unsafe {
        narwhal_ui_curve_pass_call(
            handle,
            OP_STATS,
            shared_bytes,
            16,
            out_sep.as_mut_ptr().cast::<u8>(),
            out_sep.len(),
            shared.as_mut_ptr(),
        )
    };
    assert_eq!(st_in_req, STATUS_ERR_ARG);
    assert_eq!(shared[0], sentinel);

    // 3) output overlaps required
    shared[0] = sentinel;
    let st_out_req = unsafe {
        narwhal_ui_curve_pass_call(
            handle,
            OP_STATS,
            b"{}".as_ptr(),
            2,
            shared_bytes,
            16,
            shared.as_mut_ptr(),
        )
    };
    assert_eq!(st_out_req, STATUS_ERR_ARG);
    assert_eq!(shared[0], sentinel);

    // Bad handle and bad op rejected cleanly.
    assert_eq!(narwhal_ui_curve_pass_destroy(handle), STATUS_OK);
    assert_eq!(narwhal_ui_curve_pass_destroy(handle), STATUS_ERR_HANDLE);
    let mut req3 = 0usize;
    assert_eq!(
        unsafe {
            narwhal_ui_curve_pass_call(
                handle,
                OP_STATS,
                b"{}".as_ptr(),
                2,
                out_sep.as_mut_ptr().cast::<u8>(),
                out_sep.len(),
                &mut req3,
            )
        },
        STATUS_ERR_HANDLE
    );
}
