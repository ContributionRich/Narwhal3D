//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Acceptance and contract tests for `MeshSphere` (#1223) in `command_core`:
//! centre -> radius -> vertical count -> around count, the validated effect,
//! radius 0 refused, and the C ABI effect layout.

use narwhal_command_core::engine::{
    CommandId, EffectKind, Input, Outcome, Payload, Session, Transition,
};
use narwhal_command_core::mesh_sphere::MeshSphereRequest;
use narwhal_command_core::protocol::Context;
use narwhal_command_core::{
    nc_session_create, nc_session_destroy, nc_session_effect_points, nc_session_feed,
    nc_session_resolve, EffectResult, InputRecord, PointsRecord, ReplyRecord, SessionConfig,
    ABI_VERSION, INPUT_TEXT, OK, OUTCOME_APPLIED,
};
use std::mem::size_of;
use std::ptr;

fn run(lines: &[&str]) -> (Session, narwhal_command_core::engine::Reply) {
    let ctx = Context::default();
    let (mut s, _) = Session::new(CommandId::MeshSphere, 1, &ctx);
    let mut reply = None;
    for (i, line) in lines.iter().enumerate() {
        let r = s.feed(i as u64 + 1, 1, Input::Text(line), &ctx).unwrap();
        s = r.0;
        reply = Some(r.1);
    }
    (s, reply.unwrap())
}

#[test]
fn mesh_sphere_prompt_flow_emits_the_validated_request() {
    let ctx = Context::default();
    let (s, r0) = Session::new(CommandId::MeshSphere, 7, &ctx);
    assert_eq!(r0.transition, Transition::Prompt);
    assert!(
        r0.prompt.starts_with("Center of mesh sphere"),
        "unexpected first prompt: {:?}",
        r0.prompt
    );

    let (s, r1) = s.feed(1, 7, Input::Text("1,2,3"), &ctx).unwrap();
    assert_eq!(r1.transition, Transition::Prompt);
    assert!(r1.prompt.starts_with("Radius"), "{:?}", r1.prompt);
    let (s, r2) = s.feed(2, 7, Input::Text("2.5"), &ctx).unwrap();
    assert_eq!(r2.transition, Transition::Prompt);
    assert!(r2.prompt.starts_with("Vertical"), "{:?}", r2.prompt);
    let (s, r3) = s.feed(3, 7, Input::Text("4"), &ctx).unwrap();
    assert_eq!(r3.transition, Transition::Prompt);
    assert!(r3.prompt.starts_with("Around"), "{:?}", r3.prompt);
    let (s, r4) = s.feed(4, 7, Input::Text("8"), &ctx).unwrap();
    assert_eq!(r4.transition, Transition::Effect);

    let eff = r4.effect.as_ref().unwrap();
    assert_eq!(eff.kind(), EffectKind::CreateMeshSphere);
    let expect = MeshSphereRequest {
        center: [1.0, 2.0, 3.0],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 1.0, 0.0],
        z: [0.0, 0.0, 1.0],
        radius: 2.5,
        vertical_count: 4,
        around_count: 8,
    };
    assert_eq!(eff.payload, Payload::CreateMeshSphere(expect.clone()));
    assert_eq!(
        s.effect_points(4, eff.id).unwrap(),
        vec![
            [1.0, 2.0, 3.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [2.5, 4.0, 8.0],
        ]
    );

    // The request's exact mesh: 2 + 3*8 vertices, 4*8 faces, all on r=2.5.
    let mesh = expect.mesh().unwrap();
    assert_eq!(mesh.vertices.len(), 26);
    assert_eq!(mesh.faces.len(), 32);
    for v in &mesh.vertices {
        let (dx, dy, dz) = (v[0] - 1.0, v[1] - 2.0, v[2] - 3.0);
        let d = (dx * dx + dy * dy + dz * dz).sqrt();
        assert!((d - 2.5).abs() <= 1e-9, "vertex {v:?} at {d}");
    }

    // Acknowledging the effect finishes the session.
    let (s, done) = s
        .resolve(
            4,
            eff.id,
            Outcome::Applied {
                revision: 8,
                text: "MeshSphere",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.message, "Created MeshSphere");
    assert!(s.finished());
}

#[test]
fn mesh_sphere_refuses_radius_zero_and_bad_counts_by_name() {
    // Acceptance 4 (session level): radius 0 ends the command naming the radius.
    let (_s, r) = run(&["0,0,0", "0", "4", "8"]);
    assert_eq!(r.transition, Transition::Cancelled);
    assert!(
        r.message.contains("radius must be positive"),
        "message: {:?}",
        r.message
    );

    for lines in [
        &["0,0,0", "-1", "4", "8"][..],
        &["0,0,0", "1", "1", "8"][..],
        &["0,0,0", "1", "4", "2"][..],
        &["0,0,0", "1", "2.5", "8"][..],
        &["0,0,0", "1", "4", "3.5"][..],
    ] {
        let (_s, r) = run(lines);
        assert_eq!(r.transition, Transition::Cancelled, "{lines:?}");
        assert!(
            r.message.starts_with("MeshSphere:"),
            "{lines:?} -> {:?}",
            r.message
        );
    }
}

#[test]
fn mesh_sphere_esc_at_any_step_cancels() {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::MeshSphere, 1, &ctx);
    let (_s, r) = s.feed(1, 1, Input::Cancel, &ctx).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "MeshSphere cancelled");
}

#[test]
fn mesh_sphere_c_abi_effect_layout() {
    let mut prompt = vec![0u8; 1024];
    let mut message = vec![0u8; 1024];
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
        command: CommandId::MeshSphere as u32,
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

    assert_eq!(feed_text(1, "0,0,0", &mut reply), OK);
    assert_eq!(feed_text(2, "5", &mut reply), OK);
    assert_eq!(feed_text(3, "6", &mut reply), OK);
    assert_eq!(feed_text(4, "10", &mut reply), OK);
    assert_eq!(reply.transition, 2);
    assert_eq!(reply.effect_kind, EffectKind::CreateMeshSphere as u32);
    assert_eq!(reply.point, [0.0, 0.0, 0.0]);

    let mut pts_buf = [[0.0_f64; 3]; 5];
    let mut pts = PointsRecord {
        version: ABI_VERSION,
        size: size_of::<PointsRecord>() as u32,
        request: 4,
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
    assert_eq!(pts.count, 5);
    assert_eq!(pts_buf[0], [0.0, 0.0, 0.0]);
    assert_eq!(pts_buf[4], [5.0, 6.0, 10.0]);

    let res = EffectResult {
        version: ABI_VERSION,
        size: size_of::<EffectResult>() as u32,
        request: 4,
        effect: reply.effect,
        document_revision: 4,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: b"MeshSphere".as_ptr(),
        text_len: 10,
    };
    assert_eq!(
        unsafe { nc_session_resolve(created.session, &res, &mut reply) },
        OK
    );
    assert_eq!(reply.transition, 3);
    assert_eq!(nc_session_destroy(created.session), OK);
}
