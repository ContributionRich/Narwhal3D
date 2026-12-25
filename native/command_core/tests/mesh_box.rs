//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshBox` (#1222) session contract tests.

use narwhal_command_core::engine::{CommandId, EffectKind, Input, Payload, Session, Transition};
use narwhal_command_core::mesh_box::MeshBoxRequest;
use narwhal_command_core::protocol::Context;

fn run(lines: &[&str]) -> (Session, narwhal_command_core::engine::Reply) {
    let ctx = Context::default();
    let (mut s, mut reply) = Session::new(CommandId::MeshBox, 1, &ctx);
    for (i, line) in lines.iter().enumerate() {
        (s, reply) = s.feed(i as u64 + 1, 1, Input::Text(line), &ctx).unwrap();
    }
    (s, reply)
}

#[test]
fn the_prompt_flow_emits_the_request_and_its_rows() {
    let prompts = [
        "First corner",
        "Other corner",
        "Height",
        "X count",
        "Y count",
        "Z count",
    ];
    let lines = ["4,5,1", "1,1,9", "3", "2", "3", "4"];
    for (n, prompt) in prompts.iter().enumerate() {
        let (_, reply) = run(&lines[..n]);
        assert!(reply.prompt.starts_with(prompt), "{:?}", reply.prompt);
    }
    let (s, reply) = run(&lines);
    assert_eq!(reply.transition, Transition::Effect);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreateMeshBox);
    // Corners given in descending order, the second off the base elevation.
    let want = MeshBoxRequest {
        corner: [1.0, 1.0, 1.0],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 1.0, 0.0],
        z: [0.0, 0.0, 1.0],
        size: [3.0, 4.0, 3.0],
        counts: [2, 3, 4],
    };
    assert_eq!(effect.payload, Payload::CreateMeshBox(want));
    assert_eq!(
        s.effect_points(6, effect.id).unwrap(),
        vec![
            [1.0, 1.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [3.0, 4.0, 3.0],
            [2.0, 3.0, 4.0],
        ]
    );
}

#[test]
fn a_height_point_is_measured_from_the_base_plane() {
    let (_, reply) = run(&["0,0,2", "1,1,2", "7,8,7", "1", "1", "1"]);
    let Payload::CreateMeshBox(request) = &reply.effect.unwrap().payload else {
        panic!("not a mesh box");
    };
    assert_eq!(request.size, [1.0, 1.0, 5.0]);
}

#[test]
fn bad_answers_end_with_a_named_refusal_and_no_effect() {
    for (lines, why) in [
        (["0,0,0", "1,1,0", "1", "0", "1", "1"], "X count"),
        (["0,0,0", "1,1,0", "1", "1", "1.5", "1"], "Y count"),
        (["0,0,0", "1,1,0", "1", "1", "1", "-2"], "Z count"),
        (["0,0,0", "1,1,0", "-1", "1", "1", "1"], "height"),
        (["0,0,0", "1,0,0", "1", "1", "1", "1"], "corners"),
    ] {
        let (_, reply) = run(&lines);
        assert!(reply.effect.is_none(), "{lines:?}");
        assert_eq!(reply.transition, Transition::Cancelled);
        let message = reply.message;
        assert!(message.contains(why), "{message:?}");
    }
}
