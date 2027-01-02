//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MeshBox` (#1222) session contract tests.

use narwhal_command_core::engine::{
    CommandId, EffectKind, Input, Outcome, Payload, Session, StickyStore, Transition,
};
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
    let prompts = ["First corner", "Other corner", "Height"];
    let lines = ["4,5,1", "1,1,9", "3"];
    for (n, prompt) in prompts.iter().enumerate() {
        let (_, reply) = run(&lines[..n]);
        assert!(reply.prompt.starts_with(prompt), "{:?}", reply.prompt);
    }
    let (s, reply) = run(&["XCount=2", "YCount=3", "ZCount=4", "4,5,1", "1,1,9", "3"]);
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
        s.effect_points(reply.request, effect.id).unwrap(),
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

fn request(lines: &[&str]) -> MeshBoxRequest {
    let (_, reply) = run(lines);
    match reply.effect.map(|e| e.payload) {
        Some(Payload::CreateMeshBox(r)) => r,
        other => panic!("{lines:?}: no mesh box ({other:?}); {:?}", reply.message),
    }
}

#[test]
fn a_height_point_is_measured_from_the_base_plane() {
    assert_eq!(request(&["0,0,2", "1,1,2", "7,8,7"]).size, [1.0, 1.0, 5.0]);
}

/// Reference help: the counts are options, default until typed; no count prompts.
#[test]
fn the_counts_are_options_with_a_default() {
    let r = request(&["0,0,0", "2,3,0", "1"]);
    assert_eq!(r.counts, [10, 10, 10]);
    let r = request(&["0,0,0", "XCount=3", "2,3,0", "YCount=4", "1"]);
    assert_eq!(r.counts, [3, 4, 10]);
    // At the height step too.
    let r = request(&["0,0,0", "2,3,0", "ZCount=5", "1"]);
    assert_eq!(r.counts, [10, 10, 5]);
}

/// Reference help: a number other than 0 at the first prompt sets all three counts; 0 is
/// a point at the CPlane origin.
#[test]
fn a_number_at_the_first_prompt_sets_every_count() {
    let r = request(&["3", "1,1,1", "2,3,1", "1"]);
    assert_eq!(r.counts, [3, 3, 3]);
    assert_eq!(r.corner, [1.0, 1.0, 1.0]);
    let r = request(&["0", "2,3,0", "1"]);
    assert_eq!(r.corner, [0.0, 0.0, 0.0]);
    assert_eq!(r.counts, [10, 10, 10]);
    let (_, reply) = run(&["1.5"]);
    assert!(
        reply.message.contains("whole number"),
        "{:?}",
        reply.message
    );
    assert!(reply.prompt.starts_with("First corner"));
}

/// The counts carry to the next run once a box is made.
#[test]
fn the_counts_persist_to_the_next_run() {
    let ctx = Context::default();
    let mut store = StickyStore::new();
    let (mut s, mut reply) = Session::new(CommandId::MeshBox, 1, &ctx);
    for (i, line) in ["XCount=3", "0,0,0", "2,3,0", "1"].iter().enumerate() {
        (s, reply) = s.feed(i as u64 + 1, 1, Input::Text(line), &ctx).unwrap();
    }
    assert_eq!(reply.transition, Transition::Effect);
    let id = reply.effect.as_ref().unwrap().id;
    let applied = Outcome::Applied {
        revision: 2,
        text: "MeshBox1",
    };
    (s, reply) = s.resolve(reply.request, id, applied).unwrap();
    assert_eq!(reply.transition, Transition::Done);
    store.record(StickyStore::completed(&s, &reply));
    let (s2, r2) = Session::new(CommandId::MeshBox, 2, &ctx);
    let (mut s, mut reply) = store.seed(s2, r2);
    for (i, line) in ["0,0,0", "2,3,0", "1"].iter().enumerate() {
        (s, reply) = s.feed(i as u64 + 1, 2, Input::Text(line), &ctx).unwrap();
    }
    match reply.effect.map(|e| e.payload) {
        Some(Payload::CreateMeshBox(r)) => assert_eq!(r.counts, [3, 10, 10]),
        other => panic!("{other:?}"),
    }
}

/// Reference help: Enter at the height uses the width; a negative height goes below.
#[test]
fn enter_uses_the_width_and_a_negative_height_goes_below() {
    let r = request(&["0,0,0", "2,3,0", ""]);
    assert_eq!(r.size, [2.0, 3.0, 3.0]);
    let r = request(&["0,0,0", "2,3,0", "-2"]);
    assert_eq!(r.corner, [0.0, 0.0, -2.0]);
    assert_eq!(r.size, [2.0, 3.0, 2.0]);
}

/// Reference help: Box's base modes.
#[test]
fn the_base_modes_build_their_boxes() {
    // Center: centre 0,0,0, corner 2,3,0 -> base -2..2 by -3..3.
    let r = request(&["Center", "0,0,0", "2,3,0", "1"]);
    assert_eq!(r.corner, [-2.0, -3.0, 0.0]);
    assert_eq!(r.size, [4.0, 6.0, 1.0]);
    // Diagonal: two opposite corners of the solid.
    let r = request(&["Diagonal", "0,0,0", "2,3,4"]);
    assert_eq!(r.size, [2.0, 3.0, 4.0]);
    // Cube: six square faces.
    let r = request(&["Cube", "0,0,0", "2,2,0"]);
    assert!(
        r.size.iter().all(|v| (v - 2.0).abs() < 1e-9),
        "{:?}",
        r.size
    );
    // 3Point: a rotated base.
    let r = request(&["3Point", "0,0,0", "3,3,0", "-1,1,0", "1"]);
    let s = 18f64.sqrt();
    assert!((r.size[0] - s).abs() < 1e-9 && (r.size[1] - 2f64.sqrt()).abs() < 1e-9);
    assert!((r.x[0] - r.x[1]).abs() < 1e-12, "{:?}", r.x);
    // EdgeMidpoint: midpoint 0,0,0, end 1,0,0, opposite side 0,2,0 -> 2 x 2.
    let r = request(&["EdgeMidpoint", "0,0,0", "1,0,0", "0,2,0", "1"]);
    assert!((r.size[0] - 2.0).abs() < 1e-9 && (r.size[1] - 2.0).abs() < 1e-9);
    // Vertical: the base stands up from the CPlane.
    let r = request(&["Vertical", "0,0,0", "2,0,0", "3", "1"]);
    assert!(r.z[2].abs() < 1e-12, "upright base: {:?}", r.z);
}

#[test]
fn bad_answers_end_with_a_named_refusal_and_no_effect() {
    for (lines, why) in [
        (vec!["XCount=0", "0,0,0", "1,1,0", "1"], "XCount"),
        (vec!["YCount=1.5", "0,0,0", "1,1,0", "1"], "YCount"),
        (vec!["0,0,0", "1,0,0", "1"], "corners"),
    ] {
        let (_, reply) = run(&lines);
        assert!(reply.effect.is_none(), "{lines:?}");
        assert_eq!(
            reply.transition,
            Transition::Cancelled,
            "{lines:?} {reply:?}"
        );
        let message = reply.message;
        assert!(message.contains(why), "{message:?}");
    }
}
