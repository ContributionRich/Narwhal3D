//! Input/transition traces for the native curve `Offset` command.
//!
//! Expected values come from the measured behaviour of the Python `OffsetCmd`
//! (research_all_13 #092, research_preview_14 P47): a preselected curve goes straight to
//! "Side to offset", a point there picks the side, a number there sets Distance and keeps the
//! prompt, Distance must be positive, Enter at the side prompt cancels, SubCrv is the host's.
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Reply, Session, StickyStore, Transition,
};
use narwhal_command_core::offset::{
    OffsetRequest, LOOSE_CORNER, LOOSE_TOLERANCE, NOT_POSITIVE, OFFSET_BOTH_SIDES,
    OFFSET_IN_CPLANE, OFFSET_LOOSE, OFFSET_OUTPUT_LAYER_EXPLICIT, OFFSET_OUTPUT_LAYER_INPUT,
    OFFSET_TRIM,
};
use narwhal_command_core::protocol::{CPlane, Context};

fn ctx_with(selection: &[String], cplane: CPlane) -> Context<'_> {
    Context {
        cplane,
        model_unit: "Millimeters",
        selection,
    }
}

struct Drive {
    session: Session,
    request: u64,
    selection: Vec<String>,
    cplane: CPlane,
}

impl Drive {
    fn new(selection: &[&str]) -> (Self, Reply) {
        Self::with_cplane(selection, CPlane::WORLD_TOP)
    }

    fn with_cplane(selection: &[&str], cplane: CPlane) -> (Self, Reply) {
        let selection: Vec<String> = selection.iter().map(|s| (*s).to_owned()).collect();
        let (session, reply) = Session::new(CommandId::Offset, 0, &ctx_with(&selection, cplane));
        (
            Self {
                session,
                request: 0,
                selection,
                cplane,
            },
            reply,
        )
    }

    fn input(&mut self, input: Input) -> Result<Reply, Error> {
        self.request += 1;
        let selection = self.selection.clone();
        let (next, reply) =
            self.session
                .feed(self.request, 0, input, &ctx_with(&selection, self.cplane))?;
        self.session = next;
        Ok(reply)
    }

    fn line(&mut self, line: &str) -> Reply {
        self.input(Input::Text(line)).unwrap()
    }

    fn distance(&self) -> f64 {
        self.session.divide_state().unwrap().value
    }
}

fn request(reply: &Reply) -> OffsetRequest {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreateOffsetCurve);
    assert_eq!(EffectKind::CreateOffsetCurve as u32, 43);
    match &effect.payload {
        Payload::CreateOffsetCurve(r) => r.clone(),
        other => panic!("unexpected payload {other:?}"),
    }
}

#[test]
fn preselected_curve_goes_to_the_side_prompt_and_a_pick_offsets_by_distance() {
    assert_eq!(CommandId::from_raw(44), Some(CommandId::Offset));
    let (mut d, first) = Drive::new(&["Line1"]);
    assert_eq!(first.transition, Transition::Prompt);
    assert!(
        first.prompt.starts_with("Side to offset"),
        "{}",
        first.prompt
    );
    assert!(first.prompt.contains("Distance=1"), "{}", first.prompt);
    let state = d.session.divide_state().unwrap();
    assert_eq!(
        (state.step_index, state.names.clone()),
        (1, vec!["Line1".into()])
    );
    // MEASURED #092: line (0,0,0)-(4,0,0), side 2,1,0 -> offset by Distance toward the side.
    let r = d.input(Input::Point([2.0, 1.0, 0.0])).unwrap();
    let req = request(&r);
    assert_eq!(req.name, "Line1");
    assert_eq!(req.side, [2.0, 1.0, 0.0]);
    assert_eq!(req.distance, 1.0);
    assert_eq!(req.flags, OFFSET_TRIM, "defaults: Trim=Yes only");
    assert_eq!((req.corner, req.cap), (0, 0));
    assert_eq!(req.normal, [0.0; 3]);
    assert_eq!(
        req.rows(),
        vec![
            [2.0, 1.0, 0.0],
            [1.0, 1e-3, f64::from(OFFSET_TRIM)],
            [0.0, 0.0, 0.0],
            [0.0; 3]
        ]
    );
    assert_eq!(
        d.session
            .effect_names(r.request, r.effect.as_ref().unwrap().id)
            .unwrap(),
        vec!["Line1".to_owned()]
    );
}

#[test]
fn without_a_selection_the_curve_is_asked_first_and_a_typed_point_answers_the_side() {
    let (mut d, first) = Drive::new(&[]);
    assert!(first.prompt.starts_with("Select curve"), "{}", first.prompt);
    let r = d.line("");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "Nothing selected");
    let r = d.line("Crv");
    assert!(r.prompt.starts_with("Side to offset"), "{}", r.prompt);
    let req = request(&d.line("3,-2,0"));
    assert_eq!((req.name.as_str(), req.side), ("Crv", [3.0, -2.0, 0.0]));
}

#[test]
fn a_number_at_the_side_prompt_sets_distance_and_keeps_the_prompt() {
    let (mut d, _) = Drive::new(&["C"]);
    let r = d.line("2.5");
    assert_eq!(r.transition, Transition::Prompt);
    assert!(r.prompt.starts_with("Side to offset"), "{}", r.prompt);
    assert!(r.prompt.contains("Distance=2.5"), "{}", r.prompt);
    assert_eq!(d.distance(), 2.5);
    // Not positive: refused by name, Distance unchanged.
    for bad in ["0", "-3"] {
        let r = d.line(bad);
        assert_eq!(r.transition, Transition::Prompt);
        assert_eq!(r.message, NOT_POSITIVE);
        assert_eq!(d.distance(), 2.5);
    }
    let req = request(&d.input(Input::Point([0.0, 5.0, 0.0])).unwrap());
    assert_eq!(req.distance, 2.5);
}

#[test]
fn the_distance_option_is_validated_like_the_typed_number() {
    let (mut d, _) = Drive::new(&["C"]);
    let r = d.line("Distance=4");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(d.distance(), 4.0);
    let r = d.line("Distance=-1");
    assert_eq!(r.message, NOT_POSITIVE);
    assert_eq!(d.distance(), 4.0);
    // the value sub-prompt
    let r = d.line("Distance");
    assert_eq!(d.session.divide_state().unwrap().role, 1, "{}", r.prompt);
    let r = d.line("0");
    assert_eq!(r.message, NOT_POSITIVE);
    assert_eq!(d.distance(), 4.0);
    assert_eq!(d.session.divide_state().unwrap().role, 0);
}

#[test]
fn options_reach_the_effect() {
    let cplane = CPlane {
        origin: [0.0; 3],
        x: [0.0, 1.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [1.0, 0.0, 0.0],
    };
    let (mut d, _) = Drive::with_cplane(&["C"], cplane);
    for line in [
        "Corner=Round",
        "Trim=No",
        "Tolerance=0.01",
        "BothSides=Yes",
        "InCPlane=Yes",
        "Cap=Flat",
    ] {
        let r = d.line(line);
        assert_eq!(r.transition, Transition::Prompt, "{line}: {}", r.message);
    }
    let flags = d.session.divide_state().unwrap().flags;
    assert_eq!(flags, OFFSET_BOTH_SIDES | OFFSET_IN_CPLANE);
    d.line("Loose=Yes");
    let flags = d.session.divide_state().unwrap().flags;
    assert_eq!(flags, OFFSET_LOOSE | OFFSET_BOTH_SIDES | OFFSET_IN_CPLANE);
    let req = request(&d.input(Input::Point([1.0, 1.0, 1.0])).unwrap());
    assert_eq!((req.corner, req.cap, req.tolerance), (1, 1, 0.01));
    assert_eq!(
        req.normal,
        [1.0, 0.0, 0.0],
        "InCPlane: the active CPlane normal"
    );
}

/// Reference help: with Loose=Yes, Corner and Tolerance "are not used and are not shown".
#[test]
fn loose_hides_and_refuses_corner_and_tolerance() {
    let (mut d, first) = Drive::new(&["C"]);
    for name in ["Corner=", "Tolerance="] {
        assert!(first.prompt.contains(name), "{}", first.prompt);
    }
    let loose = d.line("Loose=Yes").prompt;
    assert_eq!(
        loose,
        first
            .prompt
            .replace("Loose=No", "Loose=Yes")
            .replace("Corner=Sharp  ", "")
            .replace("Tolerance=0.001  ", ""),
        "only Corner and Tolerance are gone"
    );
    for (line, message) in [
        ("Corner=Round", LOOSE_CORNER),
        ("Corner", LOOSE_CORNER),
        ("Tolerance=0.5", LOOSE_TOLERANCE),
        ("Tolerance", LOOSE_TOLERANCE),
    ] {
        let r = d.line(line);
        assert_eq!(r.transition, Transition::Prompt);
        assert_eq!((r.message.as_str(), &r.prompt), (message, &loose), "{line}");
    }
    let shown = d.line("Loose=No").prompt;
    assert_eq!(
        shown, first.prompt,
        "both are back, with their values unchanged"
    );
}

#[test]
fn output_layer_records_the_choice_and_that_it_was_explicit() {
    let (mut d, _) = Drive::new(&["C"]);
    assert_eq!(
        d.session.divide_state().unwrap().flags & OFFSET_OUTPUT_LAYER_EXPLICIT,
        0
    );
    d.line("OutputLayer=Current");
    let flags = d.session.divide_state().unwrap().flags;
    assert_eq!(
        flags & (OFFSET_OUTPUT_LAYER_EXPLICIT | OFFSET_OUTPUT_LAYER_INPUT),
        OFFSET_OUTPUT_LAYER_EXPLICIT
    );
    d.line("OutputLayer=Input");
    let req = request(&d.input(Input::Point([0.0, 1.0, 0.0])).unwrap());
    assert_eq!(
        req.flags & (OFFSET_OUTPUT_LAYER_EXPLICIT | OFFSET_OUTPUT_LAYER_INPUT),
        OFFSET_OUTPUT_LAYER_EXPLICIT | OFFSET_OUTPUT_LAYER_INPUT
    );
}

#[test]
fn enter_at_the_side_prompt_and_esc_cancel() {
    let (mut d, _) = Drive::new(&["C"]);
    let r = d.line("");
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "Offset cancelled");
    let (mut d, _) = Drive::new(&["C"]);
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
}

#[test]
fn subcrv_hands_the_command_to_the_host_and_a_point_at_the_curve_step_is_malformed() {
    let (mut d, _) = Drive::new(&["C"]);
    assert_eq!(d.input(Input::Text("SubCrv")), Err(Error::Unsupported));
    // no state change: the side prompt still answers
    let r = d.input(Input::Point([0.0, 1.0, 0.0])).unwrap();
    assert_eq!(r.transition, Transition::Effect);
    let (mut d, _) = Drive::new(&[]);
    assert_eq!(d.input(Input::Point([0.0; 3])), Err(Error::Malformed));
}

/// #502: a completed Offset hands its OutputLayer to the next one, as the option's value and
/// not as an explicit choice (so Cap still defaults to the input's layer). Esc hands on nothing.
#[test]
fn output_layer_is_remembered_by_the_next_offset() {
    let selection = ["C".to_owned()];
    let ctx = ctx_with(&selection, CPlane::WORLD_TOP);
    let start = |store: &StickyStore| {
        let (session, reply) = Session::new(CommandId::Offset, 0, &ctx);
        let (session, reply) = store.seed(session, reply);
        let d = Drive {
            session,
            request: 0,
            selection: selection.to_vec(),
            cplane: CPlane::WORLD_TOP,
        };
        (d, reply)
    };
    let layer_flags = |d: &Drive| {
        d.session.divide_state().unwrap().flags
            & (OFFSET_OUTPUT_LAYER_EXPLICIT | OFFSET_OUTPUT_LAYER_INPUT)
    };
    let mut store = StickyStore::new();

    // Esc after choosing Input: nothing is remembered.
    let (mut d, first) = start(&store);
    assert!(
        first.prompt.contains("OutputLayer=Current"),
        "{}",
        first.prompt
    );
    d.line("OutputLayer=Input");
    let r = d.input(Input::Cancel).unwrap();
    store.record(StickyStore::completed(&d.session, &r));
    let (mut d, first) = start(&store);
    assert!(
        first.prompt.contains("OutputLayer=Current"),
        "{}",
        first.prompt
    );

    // Completed with Input: the next Offset starts there, and its effect says so.
    d.line("OutputLayer=Input");
    let r = d.input(Input::Point([0.0, 1.0, 0.0])).unwrap();
    let (session, done) = d
        .session
        .resolve(
            r.request,
            r.effect.as_ref().unwrap().id,
            Outcome::Applied {
                revision: 1,
                text: "Created Curve 1 (d=1, exact)",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    store.record(StickyStore::completed(&session, &done));
    let (mut d, first) = start(&store);
    assert!(
        first.prompt.contains("OutputLayer=Input"),
        "{}",
        first.prompt
    );
    assert_eq!(layer_flags(&d), OFFSET_OUTPUT_LAYER_INPUT);
    let req = request(&d.input(Input::Point([0.0, 1.0, 0.0])).unwrap());
    assert_ne!(req.flags & OFFSET_OUTPUT_LAYER_INPUT, 0);
}

/// MEASURED (live): a completed Offset hands its Distance to the next one; Esc does not.
#[test]
fn distance_is_remembered_by_the_next_offset() {
    let selection = ["C".to_owned()];
    let ctx = ctx_with(&selection, CPlane::WORLD_TOP);
    let start = |store: &StickyStore| {
        let (session, reply) = Session::new(CommandId::Offset, 0, &ctx);
        let (session, reply) = store.seed(session, reply);
        let d = Drive {
            session,
            request: 0,
            selection: selection.to_vec(),
            cplane: CPlane::WORLD_TOP,
        };
        (d, reply)
    };
    let mut store = StickyStore::new();
    let (mut d, _) = start(&store);
    d.line("Distance=4");
    let r = d.input(Input::Cancel).unwrap();
    store.record(StickyStore::completed(&d.session, &r));
    let (mut d, first) = start(&store);
    assert!(first.prompt.contains("Distance=1 "), "{}", first.prompt);
    d.line("Distance=3");
    let r = d.input(Input::Point([0.0, 1.0, 0.0])).unwrap();
    let (session, done) = d
        .session
        .resolve(
            r.request,
            r.effect.as_ref().unwrap().id,
            Outcome::Applied {
                revision: 1,
                text: "Created Curve 1 (d=3, exact)",
            },
        )
        .unwrap();
    store.record(StickyStore::completed(&session, &done));
    let (mut d, first) = start(&store);
    assert!(first.prompt.contains("Distance=3 "), "{}", first.prompt);
    let req = request(&d.input(Input::Point([0.0, 1.0, 0.0])).unwrap());
    assert_eq!(req.distance, 3.0);
}

#[test]
fn applied_text_and_failed_reasons_are_the_hosts_sentences() {
    let (mut d, _) = Drive::new(&["C"]);
    let r = d.input(Input::Point([0.0, 1.0, 0.0])).unwrap();
    let id = r.effect.as_ref().unwrap().id;
    let (_, done) = d
        .session
        .resolve(
            r.request,
            id,
            Outcome::Applied {
                revision: 1,
                text: "Created Offset1 (d=1, exact)",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.message, "Created Offset1 (d=1, exact)");
    let (_, failed) = d
        .session
        .resolve(
            r.request,
            id,
            Outcome::Failed {
                revision: 0,
                reason: "Offset: Cap cannot be applied to a closed curve",
            },
        )
        .unwrap();
    assert_eq!(failed.transition, Transition::Failed);
    assert_eq!(
        failed.message,
        "Offset: Cap cannot be applied to a closed curve"
    );
    assert!(d
        .session
        .resolve(
            r.request,
            id,
            Outcome::Failed {
                revision: 0,
                reason: "",
            },
        )
        .is_err());
}

#[test]
fn offset_is_in_the_native_catalog() {
    use narwhal_command_core::catalog::NATIVE;
    assert!(NATIVE
        .iter()
        .any(|(_, name, id)| *name == "offset" && *id == CommandId::Offset));
}
