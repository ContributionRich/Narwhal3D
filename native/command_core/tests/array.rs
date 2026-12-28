//! Independent input/transition traces for the native rectangular `Array` (#006).
//!
//! Expected values come from the measured command flow (research_all_13 #006: counts include
//! the original, spacings run along the CPlane axes; research_preview_14 P28: a click at
//! "Unit cell or X spacing" starts a unit cell) and the retired Python `ArrayLinearCmd`.
use narwhal_command_core::array::{Role, ARRAY_HAS_CORNER, ARRAY_HAS_X};
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Reply, Session, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::{
    nc_session_array_state, nc_session_create, nc_session_destroy, ArrayStateRecord, ContextRecord,
    ReplyRecord, SessionConfig, TextRef, ABI_VERSION, OK,
};

const FRONT: CPlane = CPlane {
    origin: [0.0; 3],
    x: [1.0, 0.0, 0.0],
    y: [0.0, 0.0, 1.0],
    z: [0.0, -1.0, 0.0],
};

struct Drive {
    session: Session,
    request: u64,
    selection: Vec<String>,
    cplane: CPlane,
}

impl Drive {
    fn with(counts: [u32; 3], cplane: CPlane) -> (Self, Reply) {
        let selection = vec!["P0".to_owned()];
        let ctx = Context {
            cplane,
            model_unit: "Millimeters",
            selection: &selection,
        };
        let (session, reply) = Session::new_array(0, &ctx, counts);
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

    fn new() -> Self {
        Self::with([2, 1, 1], CPlane::WORLD_TOP).0
    }

    fn input(&mut self, input: Input) -> Result<Reply, Error> {
        self.request += 1;
        let ctx = Context {
            cplane: self.cplane,
            model_unit: "Millimeters",
            selection: &self.selection,
        };
        let (next, reply) = self.session.feed(self.request, 0, input, &ctx)?;
        self.session = next;
        Ok(reply)
    }

    fn line(&mut self, line: &str) -> Reply {
        self.input(Input::Text(line)).unwrap()
    }

    fn run(&mut self, lines: &[&str]) -> Reply {
        let mut last = None;
        for line in lines {
            let reply = self.line(line);
            let over = reply.transition != Transition::Prompt;
            last = Some(reply);
            if over {
                break;
            }
        }
        last.unwrap()
    }
}

fn offsets(reply: &Reply) -> Vec<[f64; 3]> {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreateArray);
    match &effect.payload {
        Payload::CreateArray(r) => {
            assert_eq!(r.names, ["P0"]);
            let mut o = r.offsets.clone();
            o.sort_by(|a, b| a.partial_cmp(b).unwrap());
            o
        }
        other => panic!("unexpected payload {other:?}"),
    }
}

#[test]
fn counts_then_typed_spacings_give_exact_offsets_and_the_applied_count() {
    let mut d = Drive::new();
    let r = d.run(&["3", "2", "1"]);
    assert!(
        r.prompt.starts_with("Unit cell or X spacing"),
        "{}",
        r.prompt
    );
    let r = d.run(&["5", "7"]);
    assert!(
        r.prompt.starts_with("Press Enter to accept"),
        "{}",
        r.prompt
    );
    let r = d.line("");
    assert_eq!(
        offsets(&r),
        vec![
            [0.0, 7.0, 0.0],
            [5.0, 0.0, 0.0],
            [5.0, 7.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 7.0, 0.0]
        ]
    );
    let effect = r.effect.unwrap();
    assert!(d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "6"
            }
        )
        .is_err());
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "5",
            },
        )
        .unwrap();
    assert_eq!(done.message, "Created 5 array element(s)");
}

#[test]
fn count_prompts_default_to_the_last_counts_and_report_new_ones() {
    let (mut d, first) = Drive::with([4, 3, 1], CPlane::WORLD_TOP);
    assert!(
        first.prompt.starts_with("Number in X direction <4>"),
        "{}",
        first.prompt
    );
    assert_eq!(d.session.remembered_array_counts(), None);
    let r = d.line("");
    assert!(
        r.prompt.starts_with("Number in Y direction <3>"),
        "{}",
        r.prompt
    );
    d.run(&["", "2"]);
    assert_eq!(d.session.remembered_array_counts(), Some([4, 3, 2]));
    for (bad, message) in [
        ("1.5", "Number must be bigger than or equal to 1"),
        ("0", "Number must be bigger than or equal to 1"),
        ("abc", "'abc' is not a number"),
    ] {
        let mut d = Drive::new();
        let r = d.line(bad);
        assert_eq!(r.transition, Transition::Prompt);
        assert_eq!(r.message, message);
    }
}

#[test]
fn spacing_enter_defaults_follow_the_width_or_depth() {
    // Enter at Y uses X.
    let mut d = Drive::new();
    let r = d.run(&["3", "2", "1", "5"]);
    assert!(
        r.prompt
            .starts_with("Y spacing or first reference point <5>"),
        "{}",
        r.prompt
    );
    let o = offsets(&d.run(&["", ""]));
    assert!(o.contains(&[10.0, 5.0, 0.0]));
    // Enter at Z uses X when there are X copies ...
    let mut d = Drive::new();
    let o = offsets(&d.run(&["2", "2", "2", "5", "7", "", ""]));
    assert!(o.contains(&[5.0, 7.0, 5.0]));
    // ... and Y when there are none (OURS).
    let mut d = Drive::new();
    let o = offsets(&d.run(&["1", "2", "2", "7", "", ""]));
    assert_eq!(o, vec![[0.0, 0.0, 7.0], [0.0, 7.0, 0.0], [0.0, 7.0, 7.0]]);
    // No default: Enter cancels.
    let mut d = Drive::new();
    let r = d.run(&["1", "1", "2"]);
    assert!(!r.prompt.contains('<'), "{}", r.prompt);
    let r = d.line("");
    assert_eq!(r.transition, Transition::Cancelled);
}

#[test]
fn zero_spacing_is_refused_and_negative_reverses() {
    let mut d = Drive::new();
    d.run(&["2", "2", "2"]);
    for _ in 0..3 {
        let before = d.session.array_state().unwrap().step_index;
        let r = d.line("0");
        assert_eq!(r.message, "Array: spacing must be non-zero");
        assert_eq!(d.session.array_state().unwrap().step_index, before);
        d.line("-5");
    }
    let o = offsets(&d.line(""));
    assert_eq!(o.len(), 7);
    assert!(o.contains(&[-5.0, -5.0, -5.0]));
    let r = Drive::new().run(&["2", "1", "1", "x"]);
    assert_eq!(
        r.message,
        "Array: reference-point spacing and the unit cell are not implemented yet -- type the \
         spacing"
    );
}

#[test]
fn unit_cell_from_corners_typed_length_and_refusals() {
    // Two picked corners give X and Y spacing (signed, along the CPlane axes).
    let mut d = Drive::new();
    d.run(&["3", "2", "1"]);
    let r = d.input(Input::Point([2.0, 0.0, 0.0])).unwrap();
    assert!(
        r.prompt.starts_with("Other corner or length"),
        "{}",
        r.prompt
    );
    let s = d.session.array_state().unwrap();
    assert_eq!(
        (s.role, s.flags & ARRAY_HAS_CORNER),
        (Role::OtherCorner, ARRAY_HAS_CORNER)
    );
    let r = d.line("4,2.5,0");
    assert!(
        r.prompt.starts_with("Press Enter to accept"),
        "{}",
        r.prompt
    );
    assert!(offsets(&d.line("")).contains(&[4.0, 2.5, 0.0]));
    // A typed length at the other corner is X; Y then defaults to it.
    let mut d = Drive::new();
    let r = d.run(&["3", "2", "1", "2,0,0", "5"]);
    assert!(
        r.prompt
            .starts_with("Y spacing or first reference point <5>"),
        "{}",
        r.prompt
    );
    assert_eq!(d.session.array_state().unwrap().flags & ARRAY_HAS_CORNER, 0);
    assert!(offsets(&d.run(&["-6", ""])).contains(&[10.0, -6.0, 0.0]));
    // A flat cell and zero are refused without advancing.
    let mut d = Drive::new();
    d.run(&["2", "2", "1", "0,0,0"]);
    assert_eq!(d.line("0").message, "Array: spacing must be non-zero");
    assert_eq!(
        d.line("1e-12,2,0").message,
        "Array: the unit cell needs a width and a depth"
    );
    assert_eq!(d.session.array_state().unwrap().role, Role::OtherCorner);
    // More than one Z level cannot be a unit cell.
    let mut d = Drive::new();
    let r = d.run(&["2", "2", "2", "0,0,0"]);
    assert!(r.message.contains("more than one Z level"), "{}", r.message);
    // A click is refused where it is not a corner.
    let mut d = Drive::new();
    assert_eq!(
        d.input(Input::Point([1.0, 0.0, 0.0])).unwrap_err(),
        Error::Malformed
    );
    assert_eq!(d.session.array_state().unwrap().flags & ARRAY_HAS_X, 0);
}

#[test]
fn accept_step_one_by_one_and_cplane_axes() {
    let mut d = Drive::new();
    d.run(&["2", "1", "1", "3"]);
    assert_eq!(d.line("go").message, "Array: press Enter to accept");
    // "x" abbreviates both XNumber and XSpacing.
    assert_eq!(d.line("x").message, "Array: \"x\" is ambiguous");
    let mut d = Drive::new();
    let r = d.run(&["1", "1", "1", ""]);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "Array: 1 x 1 x 1 is only the original -- nothing was created"
    );
    // FRONT CPlane: X=(1,0,0), Y=(0,0,1), Z=(0,-1,0).
    let (mut d, _) = Drive::with([2, 1, 1], FRONT);
    let o = offsets(&d.run(&["3", "2", "2", "2", "3", "4", ""]));
    assert!(o.contains(&[4.0, 0.0, 3.0]));
    assert!(o.contains(&[0.0, -4.0, 0.0]));
    assert!(o.contains(&[4.0, -4.0, 3.0]));
}

#[test]
fn empty_selection_asks_and_session_default_counts() {
    let ctx = Context::default();
    let (mut s, r) = Session::new(CommandId::Array, 0, &ctx);
    assert!(
        r.prompt.starts_with("Select objects to array"),
        "{}",
        r.prompt
    );
    let (next, r) = s.feed(1, 0, Input::Text("P0"), &ctx).unwrap();
    s = next;
    assert_eq!(r.transition, Transition::Prompt);
    let (_, r) = s.feed(2, 0, Input::Enter, &ctx).unwrap();
    assert!(
        r.prompt.starts_with("Number in X direction <2>"),
        "{}",
        r.prompt
    );
}

#[test]
fn c_abi_array_state_record() {
    let mut prompt = [0u8; 512];
    let mut message = [0u8; 512];
    let mut reply = ReplyRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<ReplyRecord>() as u32,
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
    let unit = b"Millimeters";
    let obj = b"P0";
    let selection = [TextRef {
        text: obj.as_ptr(),
        len: obj.len(),
    }];
    let c = ContextRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<ContextRecord>() as u32,
        origin: [0.0; 3],
        xaxis: [1.0, 0.0, 0.0],
        yaxis: [0.0, 1.0, 0.0],
        zaxis: [0.0, 0.0, 1.0],
        model_unit: unit.as_ptr(),
        model_unit_len: unit.len(),
        selection: selection.as_ptr(),
        selection_len: 1,
    };
    let config = SessionConfig {
        version: ABI_VERSION,
        size: std::mem::size_of::<SessionConfig>() as u32,
        command: 30,
        reserved: 0,
        document_revision: 0,
        context: &c,
    };
    let created = unsafe { nc_session_create(&config, &mut reply) };
    assert_eq!(created.status, OK);
    let mut names = [0u8; 8];
    let mut state = ArrayStateRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<ArrayStateRecord>() as u32,
        role: 99,
        step_index: 99,
        step_count: 0,
        flags: 99,
        counts: [9; 3],
        name_count: 0,
        spacings: [-1.0; 3],
        corner: [-1.0; 3],
        names: names.as_mut_ptr(),
        names_capacity: names.len(),
        names_len: 0,
    };
    assert_eq!(
        unsafe { nc_session_array_state(created.session, &mut state) },
        OK
    );
    assert_eq!(&names[..state.names_len], b"P0");
    assert_eq!((state.role, state.step_index, state.step_count), (1, 1, 4));
    assert_eq!((state.flags, state.counts), (0, [0; 3]));
    assert_eq!(std::mem::size_of::<ArrayStateRecord>(), 112);
    assert_eq!(nc_session_destroy(created.session), OK);
}

/// DOCUMENTED (command help, Array): the accept step offers Mode (UnitCell/Fill), the
/// three counts, the three spacings and Preview; each one recomputes the copies.
#[test]
fn accept_step_options_recompute_the_offsets() {
    let mut d = Drive::new();
    let r = d.run(&["3", "1", "1", "5"]);
    assert_eq!(
        r.prompt,
        "Press Enter to accept ( Mode=UnitCell  XNumber=3  YNumber=1  ZNumber=1  XSpacing=5  \
         YSpacing=0  ZSpacing=0  Preview=Yes ):"
    );
    assert!(d.session.array_preview_offsets().is_some());
    // XNumber=4 keeps the spacing; YNumber=2 takes the X spacing as its default.
    d.line("XNumber=4");
    let r = d.line("YNumber");
    assert_eq!(r.prompt, "YNumber <1>:");
    assert!(d.session.array_preview_offsets().is_none(), "sub-prompt");
    let r = d.line("2");
    assert!(r.prompt.contains("XNumber=4  YNumber=2  "), "{}", r.prompt);
    assert!(r.prompt.contains("YSpacing=5  "), "{}", r.prompt);
    d.line("YSpacing=2");
    let r = d.line("");
    let want: Vec<[f64; 3]> = {
        let mut v = Vec::new();
        for j in 0..2 {
            for i in 0..4 {
                if i + j > 0 {
                    v.push([5.0 * i as f64, 2.0 * j as f64, 0.0]);
                }
            }
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v
    };
    assert_eq!(offsets(&r), want);
}

/// DOCUMENTED Mode=Fill: the spacing is the distance the copies fill; more copies divide
/// the same distance.
#[test]
fn fill_mode_keeps_the_distance_and_preview_no_hides_the_preview() {
    let mut d = Drive::new();
    d.run(&["3", "1", "1", "5"]);
    let r = d.line("Mode");
    assert!(r.prompt.contains("Mode=Fill  XNumber=3  "), "{}", r.prompt);
    assert!(r.prompt.contains("XSpacing=10  "), "{}", r.prompt);
    let r = d.line("XNumber=5");
    assert!(r.prompt.contains("XSpacing=10  "), "{}", r.prompt);
    let r = d.line("Preview=No");
    assert!(r.prompt.ends_with("Preview=No ):"), "{}", r.prompt);
    assert!(d.session.array_preview_offsets().is_none());
    let r = d.line("XNumber=0");
    assert_eq!(r.message, "Number must be bigger than or equal to 1");
    assert_eq!(
        d.session.clone().array_preview_offsets(),
        None,
        "Preview=No"
    );
    d.line("Preview=Yes");
    let (_, o) = d.session.array_preview_offsets().unwrap();
    assert_eq!(o.last(), Some(&[10.0, 0.0, 0.0]), "{o:?}");
    // A typed fill distance is divided over the copies.
    d.line("XSpacing=20");
    let r = d.line("");
    assert_eq!(
        offsets(&r),
        vec![
            [5.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [15.0, 0.0, 0.0],
            [20.0, 0.0, 0.0]
        ]
    );
}
