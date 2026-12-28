//! Input/transition traces for the native `Join` command.
//!
//! Expected values come from the measured behaviour of the Python `JoinCmd`: one multi-object
//! set step ("Select objects to join:"), a preselection runs at once, an empty confirm
//! cancels, fewer than two objects is refused, and the host's result and refusal sentences
//! are reported verbatim.
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Reply, Session, Transition,
    RESERVED_COMMAND_IDS, RESERVED_EFFECT_KINDS,
};
use narwhal_command_core::join::{SELECT_PROMPT, TOO_FEW};
use narwhal_command_core::protocol::{CPlane, Context};

fn ctx(selection: &[String]) -> Context<'_> {
    Context {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters",
        selection,
    }
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn start(selection: &[&str]) -> (Session, Reply) {
    Session::new(CommandId::Join, 0, &ctx(&strings(selection)))
}

fn feed(session: &Session, input: Input, selection: &[&str]) -> Result<(Session, Reply), Error> {
    session.feed(1, 0, input, &ctx(&strings(selection)))
}

fn names(reply: &Reply) -> Vec<String> {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::JoinCurves);
    assert_eq!(EffectKind::JoinCurves as u32, 41);
    match &effect.payload {
        Payload::JoinCurves(n) => n.clone(),
        other => panic!("unexpected payload {other:?}"),
    }
}

#[test]
fn a_preselection_joins_at_once_in_selection_order() {
    let (_, r) = start(&["B", "A", "C"]);
    assert_eq!(names(&r), strings(&["B", "A", "C"]));
}

#[test]
fn without_a_selection_the_command_asks_and_enter_takes_the_selection() {
    let (s, r) = start(&[]);
    assert_eq!(r.transition, Transition::Prompt);
    // The pick step offers Undo (it takes back the last pick; the host performs it).
    assert_eq!(
        r.prompt,
        format!("{} ( Undo ):", SELECT_PROMPT.trim_end_matches(':'))
    );
    let (_, r) = feed(&s, Input::Enter, &["Curve1", "Curve2"]).unwrap();
    assert_eq!(names(&r), strings(&["Curve1", "Curve2"]));
}

#[test]
fn an_empty_confirm_cancels_and_one_object_is_refused() {
    let (s, _) = start(&[]);
    let (_, r) = feed(&s, Input::Enter, &[]).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    let (_, r) = start(&["Only"]);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, TOO_FEW);
    let (_, r) = start(&["A", "A"]);
    assert_eq!(r.message, TOO_FEW, "a repeated name is one object");
}

#[test]
fn applied_text_and_failed_reasons_are_the_hosts_sentences() {
    let (s, r) = start(&["A", "B"]);
    let id = r.effect.as_ref().unwrap().id;
    let applied = "Joined 2 curves into 1: Polyline1 (2 curves)";
    let (_, done) = s
        .resolve(
            r.request,
            id,
            Outcome::Applied {
                revision: 1,
                text: applied,
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.message, applied);
    let refusal = "Join: those curves do not touch end-to-end (within 0.01)";
    let (_, failed) = s
        .resolve(
            r.request,
            id,
            Outcome::Failed {
                revision: 0,
                reason: refusal,
            },
        )
        .unwrap();
    assert_eq!(failed.transition, Transition::Failed);
    assert_eq!(failed.message, refusal);
    assert!(s
        .resolve(
            r.request,
            id,
            Outcome::Failed {
                revision: 0,
                reason: ""
            }
        )
        .is_err());
}

#[test]
fn join_is_implemented_not_reserved_and_in_the_catalog() {
    use narwhal_command_core::catalog::NATIVE;
    assert_eq!(CommandId::from_raw(42), Some(CommandId::Join));
    assert!(RESERVED_COMMAND_IDS.iter().all(|&(id, _)| id != 42));
    assert!(RESERVED_EFFECT_KINDS.iter().all(|&(id, _)| id != 41));
    assert!(NATIVE
        .iter()
        .any(|e| e.1 == "join" && e.2 == CommandId::Join));
}
