//! `Curve` session options: Degree 1..11, PersistentClose, AutoClose, Close, Sharp, Undo.
use narwhal_command_core::engine::{CommandId, Input, Payload, Reply, Session, Transition};
use narwhal_command_core::protocol::Context;

fn feed(s: Session, n: u64, input: Input) -> (Session, Reply) {
    s.feed(n, 0, input, &Context::default()).unwrap()
}

fn start() -> (Session, Reply) {
    Session::new(CommandId::Curve, 0, &Context::default())
}

fn request(reply: &Reply) -> (Vec<[f64; 3]>, i64, bool) {
    match &reply.effect.as_ref().expect("an effect").payload {
        Payload::Curves(r) => (r.points.clone(), r.degree, r.closed),
        other => panic!("unexpected payload {other:?}"),
    }
}

fn picks(mut s: Session, pts: &[[f64; 3]]) -> Session {
    for (i, p) in pts.iter().enumerate() {
        s = feed(s, 10 + i as u64, Input::Point(*p)).0;
    }
    s
}

const SQUARE: [[f64; 3]; 3] = [[0.0; 3], [4.0, 0.0, 0.0], [4.0, 4.0, 0.0]];

#[test]
fn prompts_offer_the_documented_options_and_close_sharp_from_three_points() {
    let (s, r0) = start();
    assert_eq!(
        r0.prompt,
        "Start of curve ( Degree=3  SubDFriendly=No  PersistentClose=No  AutoClose=Yes ):"
    );
    let s = picks(s, &SQUARE[..1]);
    let (s, r) = feed(s, 49, Input::Point(SQUARE[1]));
    assert_eq!(
        r.prompt,
        "Next point. Press Enter when done ( Degree=3  SubDFriendly=No  PersistentClose=No  AutoClose=Yes  Undo ):"
    );
    let (_, r) = feed(s, 50, Input::Point(SQUARE[2]));
    assert_eq!(
        r.prompt,
        "Next point. Press Enter when done ( Degree=3  SubDFriendly=No  PersistentClose=No  AutoClose=Yes  Close  Sharp  Undo ):"
    );
}

#[test]
fn degree_accepts_one_to_eleven_and_refuses_the_rest_by_name() {
    for d in [1, 5, 11] {
        let (s, _) = start();
        let (s, _) = feed(s, 1, Input::Text(&format!("Degree={d}")));
        let s = picks(s, &SQUARE);
        let (_, r) = feed(s, 99, Input::Enter);
        assert_eq!(r.transition, Transition::Effect);
        assert_eq!(request(&r).1, d);
    }
    for bad in ["0", "12", "2.5"] {
        let (s, _) = start();
        let (s, _) = feed(s, 1, Input::Text("Degree=5"));
        let (s, r) = feed(s, 2, Input::Text(&format!("Degree={bad}")));
        assert_eq!(
            r.message, "Curve: Degree must be a whole number from 1 to 11",
            "{bad}"
        );
        // The previous accepted value stays.
        assert!(r.prompt.contains("Degree=5"), "{}", r.prompt);
        let s = picks(s, &SQUARE);
        let (_, r) = feed(s, 99, Input::Enter);
        assert_eq!(request(&r).1, 5);
    }
}

#[test]
fn persistent_close_makes_enter_build_the_closed_periodic_curve() {
    let (s, _) = start();
    let (s, _) = feed(s, 1, Input::Text("PersistentClose=Yes"));
    let s = picks(s, &SQUARE);
    let (_, r) = feed(s, 99, Input::Enter);
    let (pts, _, closed) = request(&r);
    assert!(closed);
    assert_eq!(
        pts,
        SQUARE.to_vec(),
        "the unique points of the closed curve"
    );
}

#[test]
fn sharp_closes_with_a_kink_as_a_non_periodic_curve() {
    let (s, _) = start();
    let s = picks(s, &SQUARE);
    let (_, r) = feed(s, 99, Input::Text("Sharp"));
    assert_eq!(r.transition, Transition::Effect);
    let (pts, _, closed) = request(&r);
    assert!(!closed, "Sharp is not periodic");
    assert_eq!(pts, vec![SQUARE[0], SQUARE[1], SQUARE[2], SQUARE[0]]);
    // Before three points Sharp is refused.
    let (s, _) = start();
    let s = picks(s, &SQUARE[..2]);
    let (_, r) = feed(s, 99, Input::Text("Sharp"));
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "Curve: Sharp needs at least three points");
}

#[test]
fn autoclose_off_keeps_a_pick_on_the_start_as_an_ordinary_point() {
    let four = [SQUARE[0], SQUARE[1], SQUARE[2], [0.0, 4.0, 0.0], [0.0; 3]];
    let (s, _) = start();
    let (s, _) = feed(s, 1, Input::Text("AutoClose=No"));
    let s = picks(s, &four);
    let (_, r) = feed(s, 99, Input::Enter);
    let (pts, _, closed) = request(&r);
    assert!(!closed);
    assert_eq!(pts.len(), 5);
}

#[test]
fn autoclose_on_closes_when_the_start_is_picked_again() {
    let four = [SQUARE[0], SQUARE[1], SQUARE[2], [0.0, 4.0, 0.0]];
    let (s, _) = start();
    let s = picks(s, &four);
    let (_, r) = feed(s, 99, Input::Point([0.0; 3]));
    assert_eq!(r.transition, Transition::Effect);
    assert!(request(&r).2);
}

/// SubDFriendly is offered (default No) but Yes is refused by name, not silently ignored.
#[test]
fn subd_friendly_yes_is_refused_as_not_implemented() {
    let (s, _) = start();
    let (_, r) = feed(s, 1, Input::Text("SubDFriendly=Yes"));
    assert_eq!(r.message, "Curve: SubDFriendly=Yes is not implemented yet");
    assert!(r.prompt.contains("SubDFriendly=No"), "{}", r.prompt);
}
