//! Independent input/transition traces for the native `ArrayLinear`.
//!
//! Expected values come from the measured R29 flow
//! (`docs/measured/COMMAND_RESEARCH_LIVE_GEN21.md`): `Number of items <2>:`, then
//! `First reference point ( Number=4  Preview=Yes ):` and `Second reference point ( ... )`; the
//! second click creates three copies at 1x, 2x and 3x the reference vector (3.011, 6.022,
//! 9.033 for a 3.011 pick). Offsets here are checked against that closed form.
use narwhal_command_core::array_linear::{
    ARRAY_LINEAR_HAS_COUNT, ARRAY_LINEAR_HAS_FIRST, ARRAY_LINEAR_PREVIEW,
};
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Reply, Session, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::{
    nc_session_array_linear_preview, nc_session_array_linear_state, nc_session_create,
    nc_session_destroy, nc_session_feed, nc_session_resolve, ArrayLinearStateRecord, ContextRecord,
    EffectResult, InputRecord, ReplyRecord, SessionConfig, TextRef, ABI_VERSION, CAPACITY,
    INPUT_CANCEL, INPUT_POINT, INPUT_TEXT, OK, OUTCOME_APPLIED,
};

/// A CPlane whose axes are not the world's: x = world Y, y = world Z, z = world X.
const RIGHT: CPlane = CPlane {
    origin: [10.0, 0.0, 0.0],
    x: [0.0, 1.0, 0.0],
    y: [0.0, 0.0, 1.0],
    z: [1.0, 0.0, 0.0],
};

struct Drive {
    session: Session,
    request: u64,
    selection: Vec<String>,
    cplane: CPlane,
}

impl Drive {
    fn with(cplane: CPlane, selection: &[&str]) -> (Self, Reply) {
        let selection: Vec<String> = selection.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            cplane,
            model_unit: "Millimeters",
            selection: &selection,
        };
        let (session, reply) = Session::new(CommandId::ArrayLinear, 0, &ctx);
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
        Self::with(CPlane::WORLD_TOP, &["P0"]).0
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

    fn click(&mut self, p: [f64; 3]) -> Reply {
        self.input(Input::Point(p)).unwrap()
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

fn round(v: [f64; 3]) -> [f64; 3] {
    v.map(|c| (c * 1e9).round() / 1e9 + 0.0)
}

fn offsets(reply: &Reply) -> Vec<[f64; 3]> {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreateArrayLinear);
    let Payload::CreateArrayLinear(r) = &effect.payload else {
        panic!("unexpected payload {:?}", effect.payload);
    };
    assert_eq!(r.names, ["P0"]);
    r.offsets.iter().copied().map(round).collect()
}

#[test]
fn measured_flow_creates_count_minus_one_copies_along_the_vector() {
    let (mut d, first) = Drive::with(CPlane::WORLD_TOP, &["P0"]);
    assert_eq!(first.prompt, "Number of items <2>:");
    let r = d.line("4");
    assert_eq!(r.prompt, "First reference point ( Number=4  Preview=Yes ):");
    let r = d.click([0.0; 3]);
    assert_eq!(
        r.prompt,
        "Second reference point ( Number=4  Preview=Yes ):"
    );
    let r = d.click([3.011, 0.0, 0.0]);
    assert_eq!(
        offsets(&r),
        vec![[3.011, 0.0, 0.0], [6.022, 0.0, 0.0], [9.033, 0.0, 0.0]]
    );
    let effect = r.effect.unwrap();
    // More copies than were planned is malformed; the real count is reported.
    assert!(d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "4"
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
                text: "3",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.message, "Created 3 array element(s)");
}

#[test]
fn no_preselection_asks_for_objects_first() {
    let (mut d, first) = Drive::with(CPlane::WORLD_TOP, &[]);
    assert_eq!(first.prompt, "Select objects to array:");
    d.selection = vec!["P0".into()];
    let r = d.line("");
    assert_eq!(r.prompt, "Number of items <2>:");
    // Enter takes the default count of 2: one copy.
    d.line("");
    let r = d.run(&["1,1,0", "3,2,0"]);
    assert_eq!(offsets(&r), vec![[2.0, 1.0, 0.0]]);
}

#[test]
fn count_refusals_and_retries() {
    for (bad, message) in [
        ("1", "Number must be bigger than or equal to 2"),
        ("0", "Number must be bigger than or equal to 2"),
        ("-3", "Number must be bigger than or equal to 2"),
        ("2.5", ""),
        ("abc", "'abc' is not a number"),
        (
            "100002",
            "ArrayLinear: too many items. Nothing was created.",
        ),
    ] {
        let mut d = Drive::new();
        let r = d.line(bad);
        assert_eq!(r.transition, Transition::Prompt, "{bad}");
        assert_eq!(r.message, message, "{bad}");
        assert_eq!(r.prompt, "Number of items <2>:", "{bad}");
    }
}

#[test]
fn number_option_at_the_reference_points_changes_the_count() {
    let mut d = Drive::new();
    d.line("3");
    let r = d.line("Number=5");
    assert_eq!(r.prompt, "First reference point ( Number=5  Preview=Yes ):");
    // A refused count leaves the option unchanged.
    let r = d.line("Number=1");
    assert_eq!(r.message, "Number must be bigger than or equal to 2");
    assert_eq!(r.prompt, "First reference point ( Number=5  Preview=Yes ):");
    d.line("0,0,0");
    // The bare option name asks for its value.
    d.line("Number");
    let r = d.line("6");
    assert_eq!(
        r.prompt,
        "Second reference point ( Number=6  Preview=Yes ):"
    );
    let r = d.line("0,0,2");
    assert_eq!(
        offsets(&r),
        (1..6)
            .map(|k| [0.0, 0.0, 2.0 * k as f64])
            .collect::<Vec<_>>()
    );
}

#[test]
fn preview_follows_the_cursor_only_at_the_second_point() {
    let mut d = Drive::new();
    d.line("3");
    assert!(d
        .session
        .array_linear_preview([5.0, 0.0, 0.0])
        .unwrap()
        .is_empty());
    d.line("1,0,0");
    let p = d.session.array_linear_preview([1.0, 2.0, 0.0]).unwrap();
    assert_eq!(p, vec![[0.0, 2.0, 0.0], [0.0, 4.0, 0.0]]);
    // A cursor on the first point draws nothing rather than stacking copies.
    assert!(d
        .session
        .array_linear_preview([1.0, 0.0, 0.0])
        .unwrap()
        .is_empty());
    let (names, copies) = d
        .session
        .array_linear_preview_copies([1.0, 2.0, 0.0])
        .unwrap();
    assert!(!names.is_empty(), "the preview names what it copies");
    assert_eq!(copies, vec![[0.0, 2.0, 0.0], [0.0, 4.0, 0.0]]);
    let r = d.line("Preview=No");
    assert_eq!(r.prompt, "Second reference point ( Number=3  Preview=No ):");
    assert!(d
        .session
        .array_linear_preview_copies([1.0, 2.0, 0.0])
        .is_none());
    assert!(d
        .session
        .array_linear_preview([1.0, 2.0, 0.0])
        .unwrap()
        .is_empty());
    assert_eq!(
        d.session.array_linear_preview([f64::NAN, 0.0, 0.0]),
        Err(Error::Malformed)
    );
}

#[test]
fn typed_points_read_in_the_cplane_and_relative_to_the_first() {
    let mut d = Drive::with(RIGHT, &["P0"]).0;
    // CPlane (0,0,0) is world (10,0,0); "@2,0,0" is two along CPlane X = world +Y.
    let r = d.run(&["3", "0,0,0", "@2,0,0"]);
    assert_eq!(offsets(&r), vec![[0.0, 2.0, 0.0], [0.0, 4.0, 0.0]]);
}

#[test]
fn degenerate_vector_enter_and_cancel_create_nothing() {
    let mut d = Drive::new();
    d.run(&["3", "1,1,1"]);
    let r = d.click([1.0, 1.0, 1.0]);
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(
        r.message,
        "ArrayLinear: the two reference points are the same. Nothing was created."
    );
    assert!(r.prompt.starts_with("Second reference point"));
    // Enter at a reference point has no default: it cancels.
    let r = d.line("");
    assert_eq!(r.transition, Transition::Cancelled);
    assert!(r.effect.is_none());
    for steps in [&[][..], &["3"][..], &["3", "0,0,0"][..]] {
        let mut d = Drive::new();
        for line in steps {
            d.line(line);
        }
        let r = d.input(Input::Cancel).unwrap();
        assert_eq!(r.transition, Transition::Cancelled, "{steps:?}");
        assert_eq!(r.message, "ArrayLinear cancelled");
        assert!(r.effect.is_none());
    }
    // A click at the count step is refused.
    let mut d = Drive::new();
    assert_eq!(
        d.input(Input::Point([1.0; 3])).unwrap_err(),
        Error::Malformed
    );
}

#[test]
fn snapshot_flags_follow_the_answers() {
    let mut d = Drive::new();
    let s = d.session.array_linear_state().unwrap();
    assert_eq!(
        (s.step_index, s.step_count, s.flags),
        (1, 4, ARRAY_LINEAR_PREVIEW)
    );
    d.run(&["7", "1,2,3"]);
    let s = d.session.array_linear_state().unwrap();
    assert_eq!(
        (s.step_index, s.flags, s.count, s.first, s.names.clone()),
        (
            3,
            ARRAY_LINEAR_HAS_COUNT | ARRAY_LINEAR_HAS_FIRST | ARRAY_LINEAR_PREVIEW,
            7,
            [1.0, 2.0, 3.0],
            vec!["P0".to_string()]
        )
    );
}

// ------------------------------------------------------------------ C ABI and stickiness

struct Abi {
    prompt: [u8; 512],
    message: [u8; 512],
}

impl Abi {
    fn reply(&mut self) -> ReplyRecord {
        ReplyRecord {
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
            prompt: self.prompt.as_mut_ptr(),
            prompt_capacity: self.prompt.len(),
            prompt_len: 0,
            message: self.message.as_mut_ptr(),
            message_capacity: self.message.len(),
            message_len: 0,
        }
    }

    fn prompt(&self, r: &ReplyRecord) -> String {
        String::from_utf8(self.prompt[..r.prompt_len].to_vec()).unwrap()
    }
}

/// The whole sticky story runs in one test: the remembered options are process-global.
#[test]
fn c_abi_state_preview_and_options_sticky_only_on_completion() {
    let mut abi = Abi {
        prompt: [0; 512],
        message: [0; 512],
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
        command: 35,
        reserved: 0,
        document_revision: 0,
        context: &c,
    };
    let feed = |abi: &mut Abi, s, request: u64, kind: u32, text: &str, point: [f64; 3]| {
        let mut r = abi.reply();
        let input = InputRecord {
            version: ABI_VERSION,
            size: std::mem::size_of::<InputRecord>() as u32,
            request,
            document_revision: 0,
            kind,
            reserved: 0,
            point,
            text: if kind == INPUT_TEXT {
                text.as_ptr()
            } else {
                std::ptr::null()
            },
            text_len: text.len(),
            context: &c,
        };
        assert_eq!(unsafe { nc_session_feed(s, &input, &mut r) }, OK);
        r
    };
    let mut r = abi.reply();
    let created = unsafe { nc_session_create(&config, &mut r) };
    assert_eq!(created.status, OK);
    assert_eq!(abi.prompt(&r), "Number of items <2>:");
    let s = created.session;
    feed(&mut abi, s, 1, INPUT_TEXT, "5", [0.0; 3]);
    feed(&mut abi, s, 2, INPUT_TEXT, "Preview=No", [0.0; 3]);
    feed(&mut abi, s, 3, INPUT_POINT, "", [1.0, 0.0, 0.0]);

    let mut names = [0u8; 8];
    let mut state = ArrayLinearStateRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<ArrayLinearStateRecord>() as u32,
        step_index: 99,
        step_count: 0,
        flags: 99,
        count: 0,
        name_count: 0,
        reserved: 7,
        first: [-1.0; 3],
        names: names.as_mut_ptr(),
        names_capacity: names.len(),
        names_len: 0,
    };
    assert_eq!(unsafe { nc_session_array_linear_state(s, &mut state) }, OK);
    assert_eq!(&names[..state.names_len], b"P0");
    assert_eq!(
        (state.step_index, state.step_count, state.flags, state.count),
        (3, 4, ARRAY_LINEAR_HAS_COUNT | ARRAY_LINEAR_HAS_FIRST, 5)
    );
    assert_eq!(
        (state.first, state.name_count, state.reserved),
        ([1.0, 0.0, 0.0], 1, 0)
    );
    assert_eq!(std::mem::size_of::<ArrayLinearStateRecord>(), 80);

    // Preview=No: nothing to draw. Turn it back on and read the copies for a cursor.
    let mut out = [[0.0f64; 3]; 4];
    let mut count = 99usize;
    let cursor = [1.0, 0.0, 2.0];
    assert_eq!(
        unsafe { nc_session_array_linear_preview(s, &cursor, out.as_mut_ptr(), 4, &mut count) },
        OK
    );
    assert_eq!(count, 0);
    feed(&mut abi, s, 4, INPUT_TEXT, "Preview=Yes", [0.0; 3]);
    assert_eq!(
        unsafe { nc_session_array_linear_preview(s, &cursor, out.as_mut_ptr(), 2, &mut count) },
        CAPACITY
    );
    assert_eq!(count, 4);
    assert_eq!(
        unsafe { nc_session_array_linear_preview(s, &cursor, out.as_mut_ptr(), 4, &mut count) },
        OK
    );
    assert_eq!(
        out,
        [
            [0.0, 0.0, 2.0],
            [0.0, 0.0, 4.0],
            [0.0, 0.0, 6.0],
            [0.0, 0.0, 8.0]
        ]
    );
    feed(&mut abi, s, 5, INPUT_TEXT, "Preview=No", [0.0; 3]);

    // Cancelled here: the session's Number=5 / Preview=No are NOT remembered.
    let r = feed(&mut abi, s, 6, INPUT_CANCEL, "", [0.0; 3]);
    assert_eq!(r.transition, Transition::Cancelled as u32);
    assert_eq!(nc_session_destroy(s), OK);
    let mut r = abi.reply();
    let again = unsafe { nc_session_create(&config, &mut r) };
    assert_eq!(abi.prompt(&r), "Number of items <2>:");
    let s = again.session;
    feed(&mut abi, s, 1, INPUT_TEXT, "5", [0.0; 3]);
    feed(&mut abi, s, 2, INPUT_TEXT, "Preview=No", [0.0; 3]);
    feed(&mut abi, s, 3, INPUT_POINT, "", [0.0; 3]);
    let r = feed(&mut abi, s, 4, INPUT_POINT, "", [0.0, 1.0, 0.0]);
    assert_eq!(r.transition, Transition::Effect as u32);
    assert_eq!(r.effect_kind, EffectKind::CreateArrayLinear as u32);
    // Awaiting the host: still not remembered.
    let mut probe = abi.reply();
    let other = unsafe { nc_session_create(&config, &mut probe) };
    assert_eq!(abi.prompt(&probe), "Number of items <2>:");
    assert_eq!(nc_session_destroy(other.session), OK);
    let text = b"4";
    let result = EffectResult {
        version: ABI_VERSION,
        size: std::mem::size_of::<EffectResult>() as u32,
        request: r.request,
        effect: r.effect,
        document_revision: 1,
        outcome: OUTCOME_APPLIED,
        reserved: 0,
        text: text.as_ptr(),
        text_len: text.len(),
    };
    let mut done = abi.reply();
    assert_eq!(unsafe { nc_session_resolve(s, &result, &mut done) }, OK);
    assert_eq!(done.transition, Transition::Done as u32);
    assert_eq!(nc_session_destroy(s), OK);
    // Created: the next session starts from Number=5, Preview=No.
    let mut r = abi.reply();
    let next = unsafe { nc_session_create(&config, &mut r) };
    assert_eq!(abi.prompt(&r), "Number of items <5>:");
    let r = feed(&mut abi, next.session, 1, INPUT_TEXT, "", [0.0; 3]);
    assert_eq!(
        abi.prompt(&r),
        "First reference point ( Number=5  Preview=No ):"
    );
    assert_eq!(nc_session_destroy(next.session), OK);
}
