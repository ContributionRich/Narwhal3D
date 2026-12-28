//! `Arc` Center flow: the documented `Length` option at the end step.
use narwhal_command_core::engine::{CommandId, Input, Payload, Reply, Session, Transition};
use narwhal_command_core::protocol::Context;
use std::f64::consts::PI;

fn feed(s: Session, n: u64, text: &str) -> (Session, Reply) {
    s.feed(n, 0, Input::Text(text), &Context::default())
        .unwrap()
}

fn arc(reply: &Reply) -> [[f64; 3]; 3] {
    match &reply.effect.as_ref().expect("an effect").payload {
        Payload::CreateArc(a, b, c) => [*a, *b, *c],
        other => panic!("unexpected payload {other:?}"),
    }
}

fn near(a: [f64; 3], b: [f64; 3]) {
    for i in 0..3 {
        assert!((a[i] - b[i]).abs() < 1e-12, "{a:?} vs {b:?}");
    }
}

fn at_end_step() -> (Session, Reply) {
    let (s, _) = Session::new(CommandId::Arc, 0, &Context::default());
    let (s, _) = feed(s, 1, "0,0,0");
    feed(s, 2, "2,0,0")
}

#[test]
fn length_is_offered_only_at_the_end_step_and_sets_the_sweep_by_arc_length() {
    let (s, r0) = Session::new(CommandId::Arc, 0, &Context::default());
    assert!(!r0.prompt.contains("Length"), "{}", r0.prompt);
    let (_, r) = feed(s, 1, "Length");
    assert_eq!(
        r.message,
        "Arc: Length is chosen at the end point or angle prompt"
    );

    let (s, r) = at_end_step();
    assert!(r.prompt.starts_with("End point or angle ("), "{}", r.prompt);
    assert!(r.prompt.contains("Length"), "{}", r.prompt);
    let (s, r) = feed(s, 3, "Length");
    assert!(r.prompt.starts_with("Arc length"), "{}", r.prompt);
    // Radius 2, length 2pi: a half circle (sweep pi), start (2,0,0), end (-2,0,0).
    let (_, r) = feed(s, 4, &format!("{}", 2.0 * PI));
    assert_eq!(r.transition, Transition::Effect);
    let [st, mid, end] = arc(&r);
    near(st, [2.0, 0.0, 0.0]);
    near(mid, [0.0, 2.0, 0.0]);
    near(end, [-2.0, 0.0, 0.0]);
}

#[test]
fn a_negative_length_sweeps_the_other_way_and_a_full_turn_is_refused() {
    let (s, _) = at_end_step();
    let (s, _) = feed(s, 3, "Length");
    let (_, r) = feed(s, 4, &format!("{}", -PI));
    let [_, _, end] = arc(&r);
    near(end, [0.0, -2.0, 0.0]);

    let (s, _) = at_end_step();
    let (s, _) = feed(s, 3, "Length");
    let (s, r) = feed(s, 4, &format!("{}", 4.0 * PI));
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(
        r.message,
        "Arc: the length must be non-zero and shorter than the full circle"
    );
    // Still at the length prompt; a valid value then commits.
    let (_, r) = feed(s, 5, "1");
    let [_, _, end] = arc(&r);
    // Sweep 0.5 rad: 2 * (cos 0.5, sin 0.5).
    near(
        end,
        [
            2.0 * 0.877_582_561_890_372_8,
            2.0 * 0.479_425_538_604_203,
            0.0,
        ],
    );
}

#[test]
fn without_length_the_typed_number_is_still_an_angle() {
    let (s, _) = at_end_step();
    let (_, r) = feed(s, 3, "90");
    let [_, _, end] = arc(&r);
    near(end, [0.0, 2.0, 0.0]);
}
