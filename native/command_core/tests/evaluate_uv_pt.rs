//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Acceptance and contract tests for `EvaluateUVPt` in `command_core` (#979).

use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Session, Transition,
};
use narwhal_command_core::evaluate_uv_pt::{evaluate_nurbs_uv, EvaluateUvPtOptions};
use narwhal_command_core::protocol::Context;
use narwhal_command_core::{
    nc_session_claim, nc_session_create, nc_session_destroy, nc_session_effect_names,
    nc_session_effect_points, nc_session_feed, nc_session_resolve, ClaimRecord, EffectResult,
    InputRecord, NamesRecord, PointsRecord, ReplyRecord, SessionConfig, ABI_VERSION, INPUT_CANCEL,
    INPUT_ENTER, INPUT_POINT, INPUT_TEXT, OK, OUTCOME_APPLIED,
};
use narwhal_pure_core::nurbs_record::SurfaceRecord;
use std::mem::size_of;
use std::ptr;

fn plane_0_10_x_0_20() -> SurfaceRecord {
    SurfaceRecord {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![0.0, 10.0], vec![0.0, 20.0]],
        cvs: vec![
            0.0, 0.0, 0.0, // (0, 0)
            0.0, 20.0, 0.0, // (0, 20)
            10.0, 0.0, 0.0, // (10, 0)
            10.0, 20.0, 0.0, // (10, 20)
        ],
    }
}

#[test]
fn evaluate_uv_pt_prompt_flow_preselection_and_exact_plane_evaluation() {
    let ctx = Context::default();
    let (s, r0) = Session::new(CommandId::EvaluateUVPt, 4, &ctx);
    assert_eq!(r0.transition, Transition::Prompt);
    assert_eq!(r0.revision, 4);
    assert!(
        r0.prompt.starts_with("Select surface or face (")
            && r0.prompt.contains("CreatePoint=No")
            && r0.prompt.contains("Normalized=No"),
        "unexpected initial prompt: {:?}",
        r0.prompt
    );

    // Select surface by name -> prompt advances to point pick
    let (s, r1) = s.feed(1, 4, Input::Text("PlaneSrf"), &ctx).unwrap();
    assert_eq!(r1.transition, Transition::Prompt);
    assert!(
        r1.prompt.starts_with("Point on surface to evaluate ("),
        "unexpected step 1 prompt: {:?}",
        r1.prompt
    );

    // Pick point (5, 5, 0) -> emits EvaluateUVPt effect
    let (s, r2) = s.feed(2, 4, Input::Point([5.0, 5.0, 0.0]), &ctx).unwrap();
    assert_eq!(r2.transition, Transition::Effect);
    let eff = r2.effect.as_ref().unwrap();
    assert_eq!(eff.kind(), EffectKind::EvaluateUVPt);
    assert_eq!(
        eff.payload,
        Payload::EvaluateUVPt(narwhal_command_core::evaluate_uv_pt::EvaluateUvPtRequest {
            target_name: "PlaneSrf".into(),
            point: [5.0, 5.0, 0.0],
            create_point: false,
            normalized: false,
        })
    );
    assert_eq!(
        s.effect_names(2, eff.id).unwrap(),
        &["PlaneSrf".to_string()]
    );
    assert_eq!(
        s.effect_points(2, eff.id).unwrap(),
        vec![[5.0, 5.0, 0.0], [0.0, 0.0, 0.0]]
    );

    // Evaluate with pure_core on plane 0..10 x 0..20 at (5,5,0) and (2,16,0)
    let plane = plane_0_10_x_0_20();
    let raw_report = evaluate_nurbs_uv(
        &plane,
        false,
        false,
        [5.0, 5.0, 0.0],
        s.evaluate_uv_pt_options().unwrap(),
        1e-6,
    )
    .unwrap();
    assert!((raw_report.result.u - 5.0).abs() < 1e-12);
    assert!((raw_report.result.v - 5.0).abs() < 1e-12);
    assert!((raw_report.result.u_norm - 0.5).abs() < 1e-12);
    assert!((raw_report.result.v_norm - 0.25).abs() < 1e-12);

    // Read-only evaluation (CreatePoint=No) resolves cleanly at the same revision
    let (s, done) = s
        .resolve(
            2,
            eff.id,
            Outcome::Applied {
                revision: 4,
                text: &raw_report.message,
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.revision, 4);
    assert!(done.message.contains("u = 5.000000, v = 5.000000"));
    assert!(s.finished());

    // Preselection skips step 0 and lands on step 1
    let sel = vec!["FaceA".to_string()];
    let pre_ctx = Context {
        selection: &sel,
        ..Context::default()
    };
    let (_s_pre, r_pre) = Session::new(CommandId::EvaluateUVPt, 1, &pre_ctx);
    assert_eq!(r_pre.transition, Transition::Prompt);
    assert!(r_pre.prompt.starts_with("Point on surface to evaluate ("));
}

#[test]
fn evaluate_uv_pt_options_create_point_and_normalized_persist_in_session_state() {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::EvaluateUVPt, 10, &ctx);
    assert_eq!(
        s.evaluate_uv_pt_options().unwrap(),
        EvaluateUvPtOptions {
            create_point: false,
            normalized: false,
        }
    );

    // Toggle CreatePoint at step 0, explicitly set Normalized=Yes at step 0
    let (s, r1) = s.feed(1, 10, Input::Text("CreatePoint"), &ctx).unwrap();
    assert_eq!(r1.transition, Transition::Prompt);
    assert_eq!(r1.message, "CreatePoint=Yes");
    assert!(r1.prompt.contains("CreatePoint=Yes"));

    let (s, r2) = s.feed(2, 10, Input::Text("Normalized=Yes"), &ctx).unwrap();
    assert_eq!(r2.transition, Transition::Prompt);
    assert_eq!(r2.message, "Normalized=Yes");
    assert!(r2.prompt.contains("CreatePoint=Yes"));
    assert!(r2.prompt.contains("Normalized=Yes"));

    // Select surface; options persist into step 1 prompt and session state
    let (s, r3) = s.feed(3, 10, Input::Text("PlaneSrf"), &ctx).unwrap();
    assert_eq!(r3.transition, Transition::Prompt);
    assert!(r3.prompt.starts_with("Point on surface to evaluate ("));
    assert!(r3.prompt.contains("CreatePoint=Yes"));
    assert!(r3.prompt.contains("Normalized=Yes"));
    assert_eq!(
        s.evaluate_uv_pt_options().unwrap(),
        EvaluateUvPtOptions {
            create_point: true,
            normalized: true,
        }
    );

    // Toggle Normalized=No at step 1, verify CreatePoint=Yes persists
    let (s, r4) = s.feed(4, 10, Input::Text("Normalized=No"), &ctx).unwrap();
    assert_eq!(r4.transition, Transition::Prompt);
    assert!(r4.prompt.contains("CreatePoint=Yes"));
    assert!(r4.prompt.contains("Normalized=No"));

    // Toggle Normalized back to Yes by bare option name
    let (s, r5) = s.feed(5, 10, Input::Text("Normalized"), &ctx).unwrap();
    assert_eq!(r5.transition, Transition::Prompt);
    assert!(r5.prompt.contains("Normalized=Yes"));

    // Supply point (5, 5, 0) -> effect carries CreatePoint=true, Normalized=true
    let (s, r6) = s.feed(6, 10, Input::Text("5,5,0"), &ctx).unwrap();
    assert_eq!(r6.transition, Transition::Effect);
    let eff = r6.effect.as_ref().unwrap();
    assert_eq!(
        s.effect_points(6, eff.id).unwrap(),
        vec![[5.0, 5.0, 0.0], [1.0, 1.0, 0.0]]
    );

    let persisted = s.evaluate_uv_pt_options().unwrap();
    assert_eq!(
        persisted,
        EvaluateUvPtOptions {
            create_point: true,
            normalized: true,
        }
    );

    let plane = plane_0_10_x_0_20();
    let norm_report =
        evaluate_nurbs_uv(&plane, false, false, [5.0, 5.0, 0.0], persisted, 1e-6).unwrap();
    assert!(norm_report
        .message
        .contains("normalized parameters: u = 0.500000, v = 0.250000"));

    // With CreatePoint=Yes, Applied MUST advance document revision
    assert_eq!(
        s.resolve(
            6,
            eff.id,
            Outcome::Applied {
                revision: 10,
                text: "Point 01",
            },
        )
        .unwrap_err(),
        Error::Malformed
    );
    let (s_done, done) = s
        .resolve(
            6,
            eff.id,
            Outcome::Applied {
                revision: 11,
                text: "Point 01",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.revision, 11);
    assert!(s_done.finished());

    // Persisted options seeded into a subsequent session remain active
    let (s_next, r_next) = Session::new_with_evaluate_uv_pt_options(11, &ctx, persisted);
    assert!(r_next.prompt.contains("CreatePoint=Yes"));
    assert!(r_next.prompt.contains("Normalized=Yes"));
    assert_eq!(s_next.evaluate_uv_pt_options().unwrap(), persisted);
}

#[test]
fn evaluate_uv_pt_cancel_at_any_prompt_leaves_document_unchanged() {
    let ctx = Context::default();

    // 1. Cancel at step 0 ("Select surface or face:")
    let (s0, _) = Session::new(CommandId::EvaluateUVPt, 7, &ctx);
    let (s0, s0_cancel) = s0.feed(1, 7, Input::Cancel, &ctx).unwrap();
    assert_eq!(s0_cancel.transition, Transition::Cancelled);
    assert_eq!(s0_cancel.effect, None);
    assert_eq!(s0_cancel.revision, 7);
    assert_eq!(s0_cancel.message, "EvaluateUVPt cancelled");
    assert!(s0.finished());

    // Empty Enter at step 0 stays active without mutating document
    let (s_stay, r_empty) = Session::new(CommandId::EvaluateUVPt, 7, &ctx);
    let (s_stay, r_nothing) = s_stay.feed(1, 7, Input::Enter, &ctx).unwrap();
    assert_eq!(r_nothing.transition, Transition::Prompt);
    assert_eq!(r_nothing.effect, None);
    assert_eq!(r_nothing.revision, 7);
    assert_eq!(r_nothing.message, "Nothing selected");
    assert_eq!(r_empty.revision, 7);
    let (_s_stay, r_esc) = s_stay.feed(2, 7, Input::Cancel, &ctx).unwrap();
    assert_eq!(r_esc.transition, Transition::Cancelled);
    assert_eq!(r_esc.effect, None);
    assert_eq!(r_esc.revision, 7);

    // 2. Cancel at step 1 ("Point on surface to evaluate:") via Esc, Enter, or whitespace
    for cancel_input in [Input::Cancel, Input::Enter, Input::Text("   \t ")] {
        let (s, _) = Session::new(CommandId::EvaluateUVPt, 12, &ctx);
        let (s, _) = s.feed(1, 12, Input::Text("CreatePoint=Yes"), &ctx).unwrap();
        let (s, _) = s.feed(2, 12, Input::Text("SrfA"), &ctx).unwrap();
        let (s_fin, r_fin) = s.feed(3, 12, cancel_input, &ctx).unwrap();
        assert_eq!(r_fin.transition, Transition::Cancelled);
        assert_eq!(r_fin.effect, None);
        assert_eq!(r_fin.revision, 12);
        assert_eq!(r_fin.message, "EvaluateUVPt cancelled");
        assert!(s_fin.finished());
    }

    // 3. Host cancels during pending effect -> document stays at base revision
    let (s, _) = Session::new(CommandId::EvaluateUVPt, 15, &ctx);
    let (s, _) = s.feed(1, 15, Input::Text("SrfA"), &ctx).unwrap();
    let (s, eff_reply) = s.feed(2, 15, Input::Point([1.0, 2.0, 0.0]), &ctx).unwrap();
    let eff = eff_reply.effect.unwrap();
    let (s_fin, cancelled) = s
        .resolve(2, eff.id, Outcome::Cancelled { revision: 15 })
        .unwrap();
    assert_eq!(cancelled.transition, Transition::Cancelled);
    assert_eq!(cancelled.revision, 15);
    assert_eq!(cancelled.message, "EvaluateUVPt cancelled");
    assert!(s_fin.finished());
}

#[test]
fn evaluate_uv_pt_c_abi_round_trip() {
    let mut prompt = vec![0u8; 512];
    let mut message = vec![0u8; 512];
    let mut reply = ReplyRecord {
        version: ABI_VERSION,
        size: size_of::<ReplyRecord>() as u32,
        request: 0,
        document_revision: 0,
        transition: 0,
        effect_kind: 0,
        flags: 0,
        reserved: 0,
        effect: 0,
        effect_revision: 0,
        point: [0.0; 3],
        prompt: prompt.as_mut_ptr(),
        prompt_capacity: prompt.len(),
        prompt_len: 0,
        message: message.as_mut_ptr(),
        message_capacity: message.len(),
        message_len: 0,
    };
    let cfg = SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command: CommandId::EvaluateUVPt as u32,
        reserved: 0,
        document_revision: 3,
        context: ptr::null(),
    };
    let created = unsafe { nc_session_create(&cfg, &mut reply) };
    assert_eq!(created.status, OK);
    assert_eq!(reply.transition, 1);

    let feed_text = |req: u64, text: &str, reply: &mut ReplyRecord| -> i32 {
        let input = InputRecord {
            version: ABI_VERSION,
            size: size_of::<InputRecord>() as u32,
            request: req,
            document_revision: 3,
            kind: INPUT_TEXT,
            reserved: 0,
            point: [0.0; 3],
            text: text.as_ptr(),
            text_len: text.len(),
            context: ptr::null(),
        };
        unsafe { nc_session_feed(created.session, &input, reply) }
    };

    assert_eq!(feed_text(1, "Normalized=Yes", &mut reply), OK);
    assert_eq!(feed_text(2, "Plane0", &mut reply), OK);

    let pt_input = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 3,
        document_revision: 3,
        kind: INPUT_POINT,
        reserved: 0,
        point: [5.0, 5.0, 0.0],
        text: ptr::null(),
        text_len: 0,
        context: ptr::null(),
    };
    assert_eq!(
        unsafe { nc_session_feed(created.session, &pt_input, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, 2);
    assert_eq!(reply.effect_kind, EffectKind::EvaluateUVPt as u32);
    assert_eq!(reply.point, [5.0, 5.0, 0.0]);

    let mut claim = ClaimRecord {
        version: ABI_VERSION,
        size: size_of::<ClaimRecord>() as u32,
        request: 3,
        effect: reply.effect,
        document_revision: 3,
        effect_kind: 0,
        reserved: 0,
        effect_revision: 0,
        point: [0.0; 3],
    };
    assert_eq!(unsafe { nc_session_claim(created.session, &mut claim) }, OK);
    assert_eq!(claim.effect_kind, EffectKind::EvaluateUVPt as u32);
    assert_eq!(claim.point, [5.0, 5.0, 0.0]);

    let mut names_buf = vec![0u8; 64];
    let mut names = NamesRecord {
        version: ABI_VERSION,
        size: size_of::<NamesRecord>() as u32,
        request: 3,
        effect: reply.effect,
        count: 0,
        reserved: 0,
        names: names_buf.as_mut_ptr(),
        names_capacity: names_buf.len(),
        names_len: 0,
    };
    assert_eq!(
        unsafe { nc_session_effect_names(created.session, &mut names) },
        OK
    );
    assert_eq!(names.count, 1);
    assert_eq!(&names_buf[..names.names_len], b"Plane0");

    let mut pts_buf = [[0.0_f64; 3]; 2];
    let mut pts = PointsRecord {
        version: ABI_VERSION,
        size: size_of::<PointsRecord>() as u32,
        request: 3,
        effect: reply.effect,
        count: 0,
        reserved: 0,
        points: pts_buf.as_mut_ptr(),
        points_capacity: pts_buf.len(),
    };
    assert_eq!(
        unsafe { nc_session_effect_points(created.session, &mut pts) },
        OK
    );
    assert_eq!(pts.count, 2);
    assert_eq!(pts_buf[0], [5.0, 5.0, 0.0]);
    assert_eq!(pts_buf[1], [0.0, 1.0, 0.0]);

    let msg = "u=0.5, v=0.25";
    let res = EffectResult {
        version: ABI_VERSION,
        size: size_of::<EffectResult>() as u32,
        request: 3,
        effect: reply.effect,
        document_revision: 3,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: msg.as_ptr(),
        text_len: msg.len(),
    };
    assert_eq!(
        unsafe { nc_session_resolve(created.session, &res, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, 3);
    assert_eq!(nc_session_destroy(created.session), OK);

    // Unused constants silence check (INPUT_ENTER / INPUT_CANCEL)
    let _ = (INPUT_ENTER, INPUT_CANCEL);
}
