//! Input/transition traces for the native `Polyline` command (MEASURED `PolylineCmd`).
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Session, Transition,
};
use narwhal_command_core::protocol::Context;

fn feed(s: Session, n: u64, input: Input) -> (Session, narwhal_command_core::engine::Reply) {
    s.feed(n, 0, input, &Context::default()).unwrap()
}

fn start() -> Session {
    Session::new(CommandId::Polyline, 0, &Context::default()).0
}

fn points(reply: &narwhal_command_core::engine::Reply) -> Vec<[f64; 3]> {
    match &reply.effect.as_ref().expect("an effect").payload {
        Payload::CreatePolyline(p) => p.clone(),
        other => panic!("unexpected payload {other:?}"),
    }
}

#[test]
fn prompts_follow_the_point_count_and_close_appears_after_three_points() {
    let (s, r0) = Session::new(CommandId::Polyline, 0, &Context::default());
    assert_eq!(r0.transition, Transition::Prompt);
    assert_eq!(
        r0.prompt,
        "Start of polyline ( PersistentClose=No  Helpers=No  Undo ):"
    );
    let (s, r1) = feed(s, 1, Input::Point([0.0; 3]));
    assert_eq!(
        r1.prompt,
        "Next point of polyline ( PersistentClose=No  Helpers=No  Length  Undo ):"
    );
    let (s, r2) = feed(s, 2, Input::Text("4,0,0"));
    assert_eq!(
        r2.prompt,
        "Next point of polyline. Press Enter when done ( PersistentClose=No  Helpers=No  Length  Undo ):"
    );
    let (_, r3) = feed(s, 3, Input::Point([4.0, 3.0, 0.0]));
    assert_eq!(
        r3.prompt,
        "Next point of polyline. Press Enter when done ( Close  PersistentClose=No  Helpers=No  Length  Undo ):"
    );
}

#[test]
fn enter_builds_an_open_polyline_and_the_message_counts_points() {
    let s = start();
    let (s, _) = feed(s, 1, Input::Point([0.0; 3]));
    let (s, _) = feed(s, 2, Input::Text("4,0,0"));
    let (s, _) = feed(s, 3, Input::Text("4,3,0"));
    let (s, r) = feed(s, 4, Input::Enter);
    assert_eq!(r.transition, Transition::Effect);
    let effect = r.effect.clone().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreatePolyline);
    assert_eq!(points(&r), vec![[0.0; 3], [4.0, 0.0, 0.0], [4.0, 3.0, 0.0]]);
    let (_, done) = s
        .resolve(
            4,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "Polyline 1",
            },
        )
        .unwrap();
    assert_eq!(done.message, "Created Polyline 1 (3 pts)");
}

#[test]
fn close_repeats_the_start_and_is_refused_before_three_points() {
    let s = start();
    let (s, _) = feed(s, 1, Input::Point([0.0; 3]));
    let (s, _) = feed(s, 2, Input::Point([4.0, 0.0, 0.0]));
    let (s, r) = feed(s, 3, Input::Text("Close"));
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "Polyline: Close needs at least three points");
    let (s, _) = feed(s, 4, Input::Point([4.0, 3.0, 0.0]));
    let (s, r) = feed(s, 5, Input::Text("c"));
    assert_eq!(r.transition, Transition::Effect);
    let pts = points(&r);
    assert_eq!(pts.len(), 4);
    assert_eq!(pts[3], pts[0]);
    let id = r.effect.unwrap().id;
    let (_, done) = s
        .resolve(
            5,
            id,
            Outcome::Applied {
                revision: 1,
                text: "Polyline 1",
            },
        )
        .unwrap();
    assert_eq!(done.message, "Created Polyline 1 (4 pts, closed)");
}

#[test]
fn picking_the_start_again_autocloses_exactly_within_tolerance() {
    let s = start();
    let (s, _) = feed(s, 1, Input::Point([0.0; 3]));
    let (s, _) = feed(s, 2, Input::Point([4.0, 0.0, 0.0]));
    // Only two other points: the start is an ordinary point, not a close.
    let (s2, r) = feed(s.clone(), 3, Input::Point([0.005, 0.0, 0.0]));
    assert_eq!(r.transition, Transition::Prompt);
    drop(s2);
    let (s, _) = feed(s, 3, Input::Point([4.0, 3.0, 0.0]));
    // Outside the 0.01 default tolerance: an ordinary point.
    let (s2, r) = feed(s.clone(), 4, Input::Point([0.02, 0.0, 0.0]));
    assert_eq!(r.transition, Transition::Prompt);
    drop(s2);
    let (_, r) = feed(s.clone(), 4, Input::Point([0.005, 0.0, 0.0]));
    assert_eq!(r.transition, Transition::Effect);
    let pts = points(&r);
    assert_eq!(pts.len(), 4);
    assert_eq!(pts[3], [0.0; 3], "snapped onto the exact start");
    // The host's document tolerance replaces the default.
    let wide = s.set_polyline_tolerance(0.05).unwrap();
    let (_, r) = feed(wide, 4, Input::Point([0.02, 0.0, 0.0]));
    assert_eq!(r.transition, Transition::Effect);
    assert_eq!(
        start().set_polyline_tolerance(-1.0).unwrap_err(),
        Error::Malformed
    );
}

#[test]
fn undo_removes_the_last_point_without_cancelling() {
    let s = start();
    let (s, r) = feed(s, 1, Input::Text("Undo"));
    assert_eq!(r.message, "Polyline: there is no point to undo");
    let (s, _) = feed(s, 2, Input::Point([0.0; 3]));
    let (s, _) = feed(s, 3, Input::Point([1.0, 0.0, 0.0]));
    let (s, r) = feed(s, 4, Input::Text("u"));
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "Polyline: removed the last point (1 left)");
    assert_eq!(
        r.prompt,
        "Next point of polyline ( PersistentClose=No  Helpers=No  Length  Undo ):"
    );
    let (s, _) = feed(s, 5, Input::Point([2.0, 0.0, 0.0]));
    let (_, r) = feed(s, 6, Input::Enter);
    assert_eq!(points(&r), vec![[0.0; 3], [2.0, 0.0, 0.0]]);
}

#[test]
fn fewer_than_two_points_ends_with_a_message_and_helpers_toggles() {
    let s = start();
    let (s, r) = feed(s, 1, Input::Text("Helpers"));
    assert_eq!(r.transition, Transition::Prompt);
    let (s, r) = feed(s, 2, Input::Text("Yes"));
    assert!(r.prompt.contains("Helpers=Yes"), "{}", r.prompt);
    let (s, _) = feed(s, 3, Input::Point([0.0; 3]));
    let (_, r) = feed(s, 4, Input::Enter);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "Need at least 2 points");
    assert!(r.effect.is_none());
}

#[test]
fn persistent_close_closes_on_enter_from_three_points() {
    let s = start();
    let (s, r) = feed(s, 1, Input::Text("PersistentClose=Yes"));
    assert!(r.prompt.contains("PersistentClose=Yes"), "{}", r.prompt);
    let (s, _) = feed(s, 2, Input::Point([0.0; 3]));
    let (s, _) = feed(s, 3, Input::Point([4.0, 0.0, 0.0]));
    let (s, _) = feed(s, 4, Input::Point([4.0, 3.0, 0.0]));
    let (_, r) = feed(s, 5, Input::Enter);
    assert_eq!(r.transition, Transition::Effect);
    assert_eq!(
        points(&r),
        vec![[0.0; 3], [4.0, 0.0, 0.0], [4.0, 3.0, 0.0], [0.0; 3]]
    );
    // Off (the default) stays open.
    let s = start();
    let (s, _) = feed(s, 1, Input::Point([0.0; 3]));
    let (s, _) = feed(s, 2, Input::Point([4.0, 0.0, 0.0]));
    let (s, _) = feed(s, 3, Input::Point([4.0, 3.0, 0.0]));
    let (_, r) = feed(s, 4, Input::Enter);
    assert_eq!(points(&r).len(), 3);
}

#[test]
fn length_fixes_the_next_segment_and_the_pick_gives_its_direction() {
    let s = start();
    let (s, _) = feed(s, 1, Input::Text("Length"));
    let (s, r) = feed(s, 2, Input::Text("5"));
    assert_eq!(r.message, "Polyline: Length needs a start point first");
    let (s, _) = feed(s, 20, Input::Point([1.0, 1.0, 0.0]));
    let (s, _) = feed(s, 21, Input::Text("Length"));
    let (s, r) = feed(s, 22, Input::Text("5"));
    assert_eq!(r.message, "Polyline: next segment length 5");
    // The pick is 2 away along +y: the point lands 5 away along +y.
    let (s, _) = feed(s, 23, Input::Point([1.0, 3.0, 0.0]));
    // Consumed: the next pick is free.
    let (s, _) = feed(s, 24, Input::Point([7.0, 6.0, 0.0]));
    let (_, r) = feed(s, 25, Input::Enter);
    assert_eq!(
        points(&r),
        vec![[1.0, 1.0, 0.0], [1.0, 6.0, 0.0], [7.0, 6.0, 0.0]]
    );
}

#[test]
fn length_refuses_a_non_positive_value_and_undo_clears_it_first() {
    let s = start();
    let (s, _) = feed(s, 1, Input::Point([0.0; 3]));
    let (s, _) = feed(s, 2, Input::Text("Length"));
    let (s, r) = feed(s, 3, Input::Text("-2"));
    assert_eq!(r.message, "Polyline: Length must be a positive number");
    let (s, _) = feed(s, 4, Input::Text("Length"));
    let (s, _) = feed(s, 5, Input::Text("3"));
    let (s, r) = feed(s, 6, Input::Text("Undo"));
    assert_eq!(r.message, "Polyline: the next segment length is cleared");
    let (s, _) = feed(s, 7, Input::Point([10.0, 0.0, 0.0]));
    let (_, r) = feed(s, 8, Input::Enter);
    assert_eq!(points(&r), vec![[0.0; 3], [10.0, 0.0, 0.0]]);
}
