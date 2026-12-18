//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration acceptance tests for the native `Curvature` command session (#978).

use narwhal_command_core::catalog::{Catalog, Executor, HostFacts};
use narwhal_command_core::curvature::{CurvatureSample, CurvatureTarget};
use narwhal_command_core::engine::{CommandId, EffectKind, Input, Outcome, Session, Transition};
use narwhal_command_core::protocol::Context;
use narwhal_command_core::*;
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};
use std::mem::size_of;
use std::ptr;
use std::sync::Mutex;

static C_ABI_LOCK: Mutex<()> = Mutex::new(());

fn circle_knots() -> Vec<f64> {
    vec![
        0.0,
        0.0,
        FRAC_PI_2,
        FRAC_PI_2,
        PI,
        PI,
        3.0 * FRAC_PI_2,
        3.0 * FRAC_PI_2,
        TAU,
        TAU,
    ]
}

fn rational_circle_target(radius: f64, center: [f64; 3]) -> CurvatureTarget {
    let s = FRAC_1_SQRT_2;
    let pts = [
        (radius, 0.0, 1.0),
        (radius * s, radius * s, s),
        (0.0, radius, 1.0),
        (-radius * s, radius * s, s),
        (-radius, 0.0, 1.0),
        (-radius * s, -radius * s, s),
        (0.0, -radius, 1.0),
        (radius * s, -radius * s, s),
        (radius, 0.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 4);
    for &(xw, yw, w) in &pts {
        cvs.extend([xw + center[0] * w, yw + center[1] * w, center[2] * w, w]);
    }
    CurvatureTarget::nurbs_curve(3, circle_knots(), cvs, true, true).unwrap()
}

fn rational_sphere_target(radius: f64, center: [f64; 3]) -> CurvatureTarget {
    let s = FRAC_1_SQRT_2;
    let ring = [
        (1.0, 0.0, 1.0),
        (s, s, s),
        (0.0, 1.0, 1.0),
        (-s, s, s),
        (-1.0, 0.0, 1.0),
        (-s, -s, s),
        (0.0, -1.0, 1.0),
        (s, -s, s),
        (1.0, 0.0, 1.0),
    ];
    let elev = [
        (0.0, -radius, 1.0),
        (radius * s, -radius * s, s),
        (radius, 0.0, 1.0),
        (radius * s, radius * s, s),
        (0.0, radius, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 5 * 4);
    for &(cxw, cyw, wu) in &ring {
        for &(rxy, zw, wv) in &elev {
            let w = wu * wv;
            cvs.extend([
                cxw * rxy + center[0] * w,
                cyw * rxy + center[1] * w,
                wu * zw + center[2] * w,
                w,
            ]);
        }
    }
    CurvatureTarget::nurbs_surface(
        [3, 3],
        circle_knots(),
        vec![-FRAC_PI_2, -FRAC_PI_2, 0.0, 0.0, FRAC_PI_2, FRAC_PI_2],
        cvs,
        true,
        true,
        false,
    )
    .unwrap()
}

fn rational_cylinder_target(radius: f64, height: f64) -> CurvatureTarget {
    let s = FRAC_1_SQRT_2;
    let pts = [
        (radius, 0.0, 1.0),
        (radius * s, radius * s, s),
        (0.0, radius, 1.0),
        (-radius * s, radius * s, s),
        (-radius, 0.0, 1.0),
        (-radius * s, -radius * s, s),
        (0.0, -radius, 1.0),
        (radius * s, -radius * s, s),
        (radius, 0.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 2 * 4);
    for &(xw, yw, w) in &pts {
        for &z in &[0.0, height] {
            cvs.extend([xw, yw, z * w, w]);
        }
    }
    CurvatureTarget::nurbs_surface(
        [3, 2],
        circle_knots(),
        vec![0.0, height],
        cvs,
        true,
        true,
        false,
    )
    .unwrap()
}

#[test]
fn curvature_catalog_entry_resolves_native() {
    let catalog = Catalog::build(&HostFacts {
        document_adapter: true,
        ..HostFacts::default()
    });
    let entry = catalog.resolve("curvature").expect("curvature in catalog");
    assert_eq!(entry.key, "curvature");
    assert_eq!(entry.executor, Executor::Native(CommandId::Curvature));
}

#[test]
fn curvature_circle_r4_live_cursor_and_pick_report() {
    let ctx = Context::default();
    let (s, r0) = Session::new(CommandId::Curvature, 10, &ctx);
    assert_eq!(r0.transition, Transition::Prompt);
    assert!(r0.prompt.contains("Select curve or surface"));
    assert!(r0.prompt.contains("MarkCurvature=No"));

    let s = s
        .set_curvature_target(rational_circle_target(4.0, [1.0, 2.0, 0.0]))
        .unwrap();
    let (s, r1) = s.feed(1, 10, Input::Text("Circle01"), &ctx).unwrap();
    assert_eq!(r1.transition, Transition::Prompt);
    assert!(r1.prompt.contains("Select point on curve or surface"));

    // Move cursor -> live osculating circle preview, no document change.
    let (s, r2) = s
        .feed(2, 10, Input::TextWithCursor("", [10.0, 2.0, 0.0]), &ctx)
        .unwrap();
    assert_eq!(r2.transition, Transition::Prompt);
    assert_eq!(r2.revision, 10);
    assert!(r2.effect.is_none());
    let preview = s.preview_points().unwrap();
    // [point, center, x_axis, y_axis, [radius, 0, 0]]
    assert_eq!(preview.len(), 5);
    assert!((preview[0][0] - 5.0).abs() < 1e-10);
    assert!((preview[0][1] - 2.0).abs() < 1e-10);
    assert!((preview[1][0] - 1.0).abs() < 1e-10);
    assert!((preview[1][1] - 2.0).abs() < 1e-10);
    assert!((preview[4][0] - 4.0).abs() < 1e-10);

    // Pick to report (MarkCurvature=No -> prompt stays open, no effect).
    let (s, r3) = s.feed(3, 10, Input::Point([1.0, 9.0, 0.0]), &ctx).unwrap();
    assert_eq!(r3.transition, Transition::Prompt);
    assert_eq!(r3.revision, 10);
    assert!(r3.effect.is_none());
    assert!(r3.message.contains("Radius = 4"), "msg: {}", r3.message);
    assert!(
        r3.message.contains("Center = (1, 2, 0)"),
        "msg: {}",
        r3.message
    );

    // Enter after reporting finishes cleanly without modifying document.
    let (s, r4) = s.feed(4, 10, Input::Enter, &ctx).unwrap();
    assert_eq!(r4.transition, Transition::Done);
    assert_eq!(r4.revision, 10);
    assert!(s.finished());
}

#[test]
fn curvature_sphere_r2_and_mark_curvature_effect() {
    let sel = vec!["Sphere01".to_owned()];
    let ctx = Context {
        selection: &sel,
        ..Context::default()
    };
    let (s, r0) = Session::new(CommandId::Curvature, 5, &ctx);
    // Preselection advances immediately to the pick step.
    assert_eq!(r0.transition, Transition::Prompt);
    assert!(r0.prompt.contains("Select point on curve or surface"));

    let s = s
        .set_curvature_target(rational_sphere_target(2.0, [0.0, 0.0, 0.0]))
        .unwrap();

    // Toggle MarkCurvature=Yes and verify it persists in session state.
    let (s, r1) = s
        .feed(1, 5, Input::Text("MarkCurvature=Yes"), &ctx)
        .unwrap();
    assert_eq!(r1.transition, Transition::Prompt);
    assert!(r1.prompt.contains("MarkCurvature=Yes"));
    assert!(s.curvature_state().unwrap().mark_curvature);

    // Pick near (2, 0, 0) -> emits MarkCurvature effect with point + 2 circles of r=2.
    let (s, r2) = s.feed(2, 5, Input::Point([5.0, 0.0, 0.0]), &ctx).unwrap();
    assert_eq!(r2.transition, Transition::Effect);
    let eff = r2.effect.as_ref().expect("MarkCurvature effect");
    assert_eq!(eff.kind(), EffectKind::MarkCurvature);
    let pts = s.effect_points(2, eff.id).unwrap();
    // 1 point + 2 circles * 4 vectors = 9 points.
    assert_eq!(pts.len(), 9);
    assert!((pts[0][0] - 2.0).abs() < 1e-9);
    assert!((pts[4][0] - 2.0).abs() < 1e-9);
    assert!((pts[8][0] - 2.0).abs() < 1e-9);

    let state = s.curvature_state().unwrap();
    assert!(state.mark_curvature);
    let msg = state.last_report.as_deref().unwrap();
    assert!(
        msg.contains("k1 = -0.5") || msg.contains("k1 = 0.5"),
        "{msg}"
    );
    assert!(
        msg.contains("k2 = -0.5") || msg.contains("k2 = 0.5"),
        "{msg}"
    );
    assert!(msg.contains("Gaussian = 0.25"), "{msg}");

    let (s, r3) = s
        .resolve(
            2,
            eff.id,
            Outcome::Applied {
                revision: 6,
                text: "Point 1, Circle 1, Circle 2",
            },
        )
        .unwrap();
    assert_eq!(r3.transition, Transition::Done);
    assert_eq!(r3.revision, 6);
    assert!(r3.message.contains("Gaussian = 0.25"));
    assert!(r3.message.contains("(marked: Point 1, Circle 1, Circle 2)"));
    assert!(s.curvature_state().unwrap().mark_curvature);
}

#[test]
fn curvature_cylinder_r3_reports_and_marks_one_circle() {
    let sel = vec!["Cyl01".to_owned()];
    let ctx = Context {
        selection: &sel,
        ..Context::default()
    };
    let (s, _) = Session::new(CommandId::Curvature, 1, &ctx);
    let s = s
        .set_curvature_target(rational_cylinder_target(3.0, 10.0))
        .unwrap();

    // Pick at (6, 0, 4) -> closest point (3, 0, 4), |k1|=1/3, k2=0, K=0.
    let (s, r1) = s.feed(1, 1, Input::Point([6.0, 0.0, 4.0]), &ctx).unwrap();
    assert_eq!(r1.transition, Transition::Prompt);
    assert!(
        r1.message.contains("k1 = -0.333333") || r1.message.contains("k1 = 0.333333"),
        "{}",
        r1.message
    );
    assert!(
        r1.message.contains("k2 = 0    Gaussian = 0    Mean = "),
        "{}",
        r1.message
    );
    let sample = s.curvature_state().unwrap().last_pick.unwrap();
    let CurvatureSample::Surface { eval, .. } = sample else {
        panic!("expected surface curvature sample");
    };
    assert!(eval.k2.abs() < 1e-12, "k2={}", eval.k2);
    assert!(eval.gaussian.abs() < 1e-12, "K={}", eval.gaussian);

    // Enable MarkCurvature -> only 1 circle (radius 3) because k2=0.
    let (s, _) = s.feed(2, 1, Input::Text("MarkCurvature"), &ctx).unwrap();
    assert!(s.curvature_state().unwrap().mark_curvature);
    let (s, r3) = s.feed(3, 1, Input::Point([0.0, 6.0, 5.0]), &ctx).unwrap();
    assert_eq!(r3.transition, Transition::Effect);
    let eff = r3.effect.as_ref().unwrap();
    let pts = s.effect_points(3, eff.id).unwrap();
    assert_eq!(pts.len(), 5);
    assert!((pts[0][1] - 3.0).abs() < 1e-9);
    assert!((pts[0][2] - 5.0).abs() < 1e-9);
    assert!((pts[4][0] - 3.0).abs() < 1e-9);
}

#[test]
fn curvature_cancel_at_any_prompt_leaves_document_unchanged() {
    let ctx = Context::default();

    // 1. Cancel at selection prompt via Cancel (Esc) and empty Enter.
    let (s0, _) = Session::new(CommandId::Curvature, 42, &ctx);
    let (s0_esc, r_esc) = s0.feed(1, 42, Input::Cancel, &ctx).unwrap();
    assert_eq!(r_esc.transition, Transition::Cancelled);
    assert_eq!(r_esc.revision, 42);
    assert_eq!(r_esc.message, "Curvature cancelled");
    assert!(r_esc.effect.is_none());
    assert!(s0_esc.finished());

    let (s0, _) = Session::new(CommandId::Curvature, 42, &ctx);
    let (s0_ent, r_ent) = s0.feed(1, 42, Input::Enter, &ctx).unwrap();
    assert_eq!(r_ent.transition, Transition::Cancelled);
    assert_eq!(r_ent.revision, 42);
    assert!(s0_ent.finished());

    // 2. Cancel at pick prompt (after toggling option and moving cursor).
    let (s1, _) = Session::new(CommandId::Curvature, 42, &ctx);
    let s1 = s1
        .set_curvature_target(rational_circle_target(4.0, [0.0, 0.0, 0.0]))
        .unwrap();
    let (s1, _) = s1
        .feed(1, 42, Input::Text("MarkCurvature=Yes"), &ctx)
        .unwrap();
    let (s1, _) = s1.feed(2, 42, Input::Text("Circle01"), &ctx).unwrap();
    assert!(s1.curvature_state().unwrap().mark_curvature);
    let (s1, _) = s1
        .feed(3, 42, Input::TextWithCursor("", [5.0, 0.0, 0.0]), &ctx)
        .unwrap();
    let (s1_esc, r1_esc) = s1.feed(4, 42, Input::Cancel, &ctx).unwrap();
    assert_eq!(r1_esc.transition, Transition::Cancelled);
    assert_eq!(r1_esc.revision, 42);
    assert!(r1_esc.effect.is_none());
    assert!(s1_esc.finished());

    // 3. Empty Enter at pick prompt before any pick cancels cleanly.
    let (s1_ent, r1_ent) = s1.feed(4, 42, Input::Enter, &ctx).unwrap();
    assert_eq!(r1_ent.transition, Transition::Cancelled);
    assert_eq!(r1_ent.revision, 42);
    assert!(s1_ent.finished());

    // 4. Cancel while MarkCurvature option sub-prompt is open.
    let (s2, _) = Session::new(CommandId::Curvature, 42, &ctx);
    let (s2, _) = s2.feed(1, 42, Input::Text("Circle01"), &ctx).unwrap();
    let (s2, r_sub) = s2.feed(2, 42, Input::Text("MarkCurvature="), &ctx).unwrap();
    assert_eq!(r_sub.transition, Transition::Prompt);
    let (s2_cancel, r2_cancel) = s2.feed(3, 42, Input::Cancel, &ctx).unwrap();
    assert_eq!(r2_cancel.transition, Transition::Cancelled);
    assert_eq!(r2_cancel.revision, 42);
    assert!(s2_cancel.finished());
}

#[test]
fn curvature_c_abi_mark_curvature_persists_across_completed_sessions() {
    let _guard = C_ABI_LOCK.lock().unwrap();
    let mut prompt = vec![0u8; 256];
    let mut message = vec![0u8; 256];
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
        command: CommandId::Curvature as u32,
        reserved: 0,
        document_revision: 1,
        context: ptr::null(),
    };

    let created = unsafe { nc_session_create(&cfg, &mut reply) };
    assert_eq!(created.status, OK);
    let s1 = created.session;

    let send_text = |s, req, rev, txt: &str, r: &mut ReplyRecord| unsafe {
        let rec = InputRecord {
            version: ABI_VERSION,
            size: size_of::<InputRecord>() as u32,
            request: req,
            document_revision: rev,
            kind: INPUT_TEXT,
            reserved: 0,
            point: [0.0; 3],
            text: txt.as_ptr(),
            text_len: txt.len(),
            context: ptr::null(),
        };
        nc_session_feed(s, &rec, r)
    };

    assert_eq!(send_text(s1, 1, 1, "MarkCurvature=Yes", &mut reply), OK);
    assert_eq!(send_text(s1, 2, 1, "Curve01", &mut reply), OK);
    assert_eq!(send_text(s1, 3, 1, "1,2,0", &mut reply), OK);
    assert_eq!(reply.transition, 2); // EFFECT
    assert_eq!(reply.effect_kind, EffectKind::MarkCurvature as u32);

    let applied = b"Point 1";
    let outcome = EffectResult {
        version: ABI_VERSION,
        size: size_of::<EffectResult>() as u32,
        request: 3,
        effect: reply.effect,
        document_revision: 2,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: applied.as_ptr(),
        text_len: applied.len(),
    };
    assert_eq!(unsafe { nc_session_resolve(s1, &outcome, &mut reply) }, OK);
    assert_eq!(reply.transition, 3); // DONE
    assert_eq!(nc_session_destroy(s1), OK);

    // Next session remembers MarkCurvature=Yes!
    let created2 = unsafe { nc_session_create(&cfg, &mut reply) };
    assert_eq!(created2.status, OK);
    let p2 = std::str::from_utf8(&prompt[..reply.prompt_len]).unwrap();
    assert!(p2.contains("MarkCurvature=Yes"), "prompt: {p2}");
    let s2 = created2.session;

    // Reset back to No and cancel: cancelled session should NOT overwrite sticky option,
    // then reset cleanly via completion so parallel tests see clean state if needed.
    assert_eq!(send_text(s2, 1, 1, "MarkCurvature=No", &mut reply), OK);
    let cancel = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 2,
        document_revision: 1,
        kind: INPUT_CANCEL,
        reserved: 0,
        point: [0.0; 3],
        text: ptr::null(),
        text_len: 0,
        context: ptr::null(),
    };
    assert_eq!(unsafe { nc_session_feed(s2, &cancel, &mut reply) }, OK);
    assert_eq!(reply.transition, 4); // CANCELLED
    assert_eq!(nc_session_destroy(s2), OK);

    let created3 = unsafe { nc_session_create(&cfg, &mut reply) };
    assert_eq!(created3.status, OK);
    let p3 = std::str::from_utf8(&prompt[..reply.prompt_len]).unwrap();
    assert!(
        p3.contains("MarkCurvature=Yes"),
        "cancel must not alter sticky: {p3}"
    );
    // Restore default No cleanly.
    let s3 = created3.session;
    assert_eq!(send_text(s3, 1, 1, "MarkCurvature=No", &mut reply), OK);
    assert_eq!(send_text(s3, 2, 1, "Curve01", &mut reply), OK);
    assert_eq!(send_text(s3, 3, 1, "0,0,0", &mut reply), OK);
    assert_eq!(send_text(s3, 4, 1, "", &mut reply), OK);
    assert_eq!(reply.transition, 3); // DONE
    assert_eq!(nc_session_destroy(s3), OK);
}

#[test]
fn curvature_c_abi_target_attachment_and_validation() {
    let _guard = C_ABI_LOCK.lock().unwrap();
    let mut prompt = vec![0u8; 512];
    let mut msg = vec![0u8; 512];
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
        message: msg.as_mut_ptr(),
        message_capacity: msg.len(),
        message_len: 0,
    };

    let cfg = SessionConfig {
        version: ABI_VERSION,
        size: size_of::<SessionConfig>() as u32,
        command: CommandId::Curvature as u32,
        reserved: 0,
        document_revision: 1,
        context: ptr::null(),
    };
    let created = unsafe { nc_session_create(&cfg, &mut reply) };
    assert_eq!(created.status, OK);
    let s = created.session;

    // Select curve object via text input, then attach exact r=4 rational circle via C ABI.
    let obj = b"Circle01";
    let sel_in = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 1,
        document_revision: 1,
        kind: INPUT_TEXT,
        reserved: 0,
        point: [0.0; 3],
        text: obj.as_ptr(),
        text_len: obj.len(),
        context: ptr::null(),
    };
    assert_eq!(unsafe { nc_session_feed(s, &sel_in, &mut reply) }, OK);

    let circle = rational_circle_target(4.0, [0.0, 0.0, 0.0]);
    let CurvatureTarget::NurbsCurve {
        order,
        knots,
        cvs,
        rational,
        ..
    } = &circle
    else {
        panic!("expected nurbs curve");
    };
    let curve_rec = CurvatureTargetRecord {
        version: ABI_VERSION,
        size: size_of::<CurvatureTargetRecord>() as u32,
        target_kind: CURVATURE_TARGET_CURVE,
        flags: if *rational {
            CURVATURE_FLAG_RATIONAL
        } else {
            0
        } | CURVATURE_FLAG_CLOSED_U,
        order_u: *order as u32,
        order_v: 0,
        reserved: 0,
        knots_u: knots.as_ptr(),
        knots_u_len: knots.len(),
        knots_v: ptr::null(),
        knots_v_len: 0,
        cvs: cvs.as_ptr(),
        cvs_len: cvs.len(),
    };
    assert_eq!(
        unsafe { nc_session_set_curvature_target(s, &curve_rec) },
        OK
    );

    // Live cursor update computes preview circle points over C ABI.
    let cursor_in = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 2,
        document_revision: 1,
        kind: INPUT_TEXT_CURSOR,
        reserved: 0,
        point: [8.0, 0.0, 0.0],
        text: ptr::null(),
        text_len: 0,
        context: ptr::null(),
    };
    assert_eq!(unsafe { nc_session_feed(s, &cursor_in, &mut reply) }, OK);
    let mut pts = [[0.0_f64; 3]; 8];
    let mut preview_rec = PointsRecord {
        version: ABI_VERSION,
        size: size_of::<PointsRecord>() as u32,
        request: 0,
        effect: 0,
        count: 0,
        reserved: 0,
        points: pts.as_mut_ptr(),
        points_capacity: pts.len(),
    };
    assert_eq!(
        unsafe { nc_session_preview_points(s, &mut preview_rec) },
        OK
    );
    assert_eq!(preview_rec.count, 5);
    assert!((pts[0][0] - 4.0).abs() < 1e-11);
    assert!((pts[4][0] - 4.0).abs() < 1e-11);

    // Pick at (0, 6, 0) reports exact Radius = 4 and Center = (0, 0, 0).
    let pick_in = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 3,
        document_revision: 1,
        kind: INPUT_POINT,
        reserved: 0,
        point: [0.0, 6.0, 0.0],
        text: ptr::null(),
        text_len: 0,
        context: ptr::null(),
    };
    assert_eq!(unsafe { nc_session_feed(s, &pick_in, &mut reply) }, OK);
    let rep = std::str::from_utf8(&msg[..reply.message_len]).unwrap();
    assert!(rep.contains("Radius = 4"), "report: {rep}");
    assert!(rep.contains("Center = (0, 0, 0)"), "report: {rep}");

    // Negative FFI checks on nc_session_set_curvature_target.
    assert_eq!(
        unsafe { nc_session_set_curvature_target(s, ptr::null()) },
        MALFORMED
    );
    let mut bad_rec = curve_rec;
    bad_rec.version = ABI_VERSION + 1;
    assert_eq!(
        unsafe { nc_session_set_curvature_target(s, &bad_rec) },
        VERSION_MISMATCH
    );
    bad_rec = curve_rec;
    bad_rec.reserved = 1;
    assert_eq!(
        unsafe { nc_session_set_curvature_target(s, &bad_rec) },
        MALFORMED
    );
    bad_rec = curve_rec;
    bad_rec.knots_u_len = usize::MAX;
    assert_eq!(
        unsafe { nc_session_set_curvature_target(s, &bad_rec) },
        MALFORMED
    );
    bad_rec = curve_rec;
    let unaligned_addr = (knots.as_ptr() as usize) + 1;
    bad_rec.knots_u = unaligned_addr as *const f64;
    assert_eq!(
        unsafe { nc_session_set_curvature_target(s, &bad_rec) },
        MALFORMED
    );

    // Enable MarkCurvature=Yes, swap to sphere r=2, pick -> BUSY while effect pending -> DONE -> CLOSED.
    let mark = b"MarkCurvature=Yes";
    let mark_in = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 4,
        document_revision: 1,
        kind: INPUT_TEXT,
        reserved: 0,
        point: [0.0; 3],
        text: mark.as_ptr(),
        text_len: mark.len(),
        context: ptr::null(),
    };
    assert_eq!(unsafe { nc_session_feed(s, &mark_in, &mut reply) }, OK);

    let sphere = rational_sphere_target(2.0, [0.0, 0.0, 0.0]);
    let CurvatureTarget::NurbsSurface { surface, .. } = &sphere else {
        panic!("expected nurbs surface");
    };
    let srf_rec = CurvatureTargetRecord {
        version: ABI_VERSION,
        size: size_of::<CurvatureTargetRecord>() as u32,
        target_kind: CURVATURE_TARGET_SURFACE,
        flags: if surface.rational() {
            CURVATURE_FLAG_RATIONAL
        } else {
            0
        } | CURVATURE_FLAG_CLOSED_U,
        order_u: surface.order()[0] as u32,
        order_v: surface.order()[1] as u32,
        reserved: 0,
        knots_u: surface.knots_u().as_ptr(),
        knots_u_len: surface.knots_u().len(),
        knots_v: surface.knots_v().as_ptr(),
        knots_v_len: surface.knots_v().len(),
        cvs: surface.cvs().as_ptr(),
        cvs_len: surface.cvs().len(),
    };
    assert_eq!(unsafe { nc_session_set_curvature_target(s, &srf_rec) }, OK);

    let spick_in = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 5,
        document_revision: 1,
        kind: INPUT_POINT,
        reserved: 0,
        point: [4.0, 0.0, 0.0],
        text: ptr::null(),
        text_len: 0,
        context: ptr::null(),
    };
    assert_eq!(unsafe { nc_session_feed(s, &spick_in, &mut reply) }, OK);
    assert_eq!(reply.transition, 2); // EFFECT
    assert_eq!(reply.effect_kind, EffectKind::MarkCurvature as u32);
    assert_eq!(
        unsafe { nc_session_set_curvature_target(s, &srf_rec) },
        BUSY
    );

    let mut eff_pts = [[0.0_f64; 3]; 12];
    let mut eff_rec = PointsRecord {
        version: ABI_VERSION,
        size: size_of::<PointsRecord>() as u32,
        request: 5,
        effect: reply.effect,
        count: 0,
        reserved: 0,
        points: eff_pts.as_mut_ptr(),
        points_capacity: eff_pts.len(),
    };
    assert_eq!(unsafe { nc_session_effect_points(s, &mut eff_rec) }, OK);
    assert_eq!(eff_rec.count, 9);
    assert!((eff_pts[4][0] - 2.0).abs() < 1e-11);
    assert!((eff_pts[8][0] - 2.0).abs() < 1e-11);

    let applied = b"Point 1, Circle 1, Circle 2";
    let outcome = EffectResult {
        version: ABI_VERSION,
        size: size_of::<EffectResult>() as u32,
        request: 5,
        effect: reply.effect,
        document_revision: 2,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: applied.as_ptr(),
        text_len: applied.len(),
    };
    assert_eq!(unsafe { nc_session_resolve(s, &outcome, &mut reply) }, OK);
    let done_msg = std::str::from_utf8(&msg[..reply.message_len]).unwrap();
    assert!(
        done_msg.contains("k1 = -0.5    k2 = -0.5    Gaussian = 0.25"),
        "{done_msg}"
    );
    assert_eq!(
        unsafe { nc_session_set_curvature_target(s, &srf_rec) },
        CLOSED
    );
    assert_eq!(nc_session_destroy(s), OK);
    assert_eq!(
        unsafe { nc_session_set_curvature_target(s, &srf_rec) },
        STALE
    );

    // Non-Curvature session returns UNSUPPORTED; also reset sticky MarkCurvature back to false cleanly.
    let pt_cfg = SessionConfig {
        command: CommandId::Point as u32,
        ..cfg
    };
    let pt = unsafe { nc_session_create(&pt_cfg, &mut reply) };
    assert_eq!(pt.status, OK);
    assert_eq!(
        unsafe { nc_session_set_curvature_target(pt.session, &srf_rec) },
        UNSUPPORTED
    );
    assert_eq!(nc_session_destroy(pt.session), OK);

    let reset = unsafe { nc_session_create(&cfg, &mut reply) };
    assert_eq!(reset.status, OK);
    let reset_no = b"MarkCurvature=No";
    let r_in1 = InputRecord {
        version: ABI_VERSION,
        size: size_of::<InputRecord>() as u32,
        request: 1,
        document_revision: 1,
        kind: INPUT_TEXT,
        reserved: 0,
        point: [0.0; 3],
        text: reset_no.as_ptr(),
        text_len: reset_no.len(),
        context: ptr::null(),
    };
    assert_eq!(
        unsafe { nc_session_feed(reset.session, &r_in1, &mut reply) },
        OK
    );
    assert_eq!(
        unsafe {
            nc_session_feed(
                reset.session,
                &InputRecord {
                    request: 2,
                    text: obj.as_ptr(),
                    text_len: obj.len(),
                    ..r_in1
                },
                &mut reply,
            )
        },
        OK
    );
    assert_eq!(
        unsafe { nc_session_set_curvature_target(reset.session, &curve_rec) },
        OK
    );
    assert_eq!(
        unsafe {
            nc_session_feed(
                reset.session,
                &InputRecord {
                    request: 3,
                    ..pick_in
                },
                &mut reply,
            )
        },
        OK
    );
    assert_eq!(
        unsafe {
            nc_session_feed(
                reset.session,
                &InputRecord {
                    request: 4,
                    kind: INPUT_ENTER,
                    text: ptr::null(),
                    text_len: 0,
                    ..r_in1
                },
                &mut reply,
            )
        },
        OK
    );
    assert_eq!(nc_session_destroy(reset.session), OK);
}
