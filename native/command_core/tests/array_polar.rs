//! Independent input/transition traces for the native `ArrayPolar` (#705).
//!
//! Expected values come from the measured command flow (research_all_13 #007: the axis is the
//! CPlane normal through the centre; Enter at the centre is the CPlane origin, Enter at the
//! fill angle 360; a count below 2 is refused and a non-whole count asked again) and the
//! retired Python `ArrayPolarCmd`. Copy positions are checked against closed-form rotations.
use narwhal_command_core::array_polar::{
    ARRAY_POLAR_HAS_CENTER, ARRAY_POLAR_HAS_COUNT, ARRAY_POLAR_HAS_FILL,
};
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Reply, Session, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::{
    nc_session_array_polar_state, nc_session_create, nc_session_destroy, ArrayPolarStateRecord,
    ContextRecord, ReplyRecord, SessionConfig, TextRef, ABI_VERSION, OK,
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
    fn with(cplane: CPlane, selection: &[&str]) -> (Self, Reply) {
        let selection: Vec<String> = selection.iter().map(|s| s.to_string()).collect();
        let ctx = Context {
            cplane,
            model_unit: "Millimeters",
            selection: &selection,
        };
        let (session, reply) = Session::new(CommandId::ArrayPolar, 0, &ctx);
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

/// Where each copy sends `p`, sorted.
fn images(reply: &Reply, p: [f64; 3]) -> Vec<[f64; 3]> {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreateArrayPolar);
    let Payload::CreateArrayPolar(r) = &effect.payload else {
        panic!("unexpected payload {:?}", effect.payload);
    };
    assert_eq!(r.names, ["P0"]);
    let rows = r.rows();
    assert_eq!(rows.len(), 4 * r.transforms.len());
    let mut out: Vec<[f64; 3]> = rows
        .chunks(4)
        .map(|m| {
            let dot = |a: [f64; 3]| a[0] * p[0] + a[1] * p[1] + a[2] * p[2];
            let q = [
                dot(m[0]) + m[3][0],
                dot(m[1]) + m[3][1],
                dot(m[2]) + m[3][2],
            ];
            q.map(|v| (v * 1e9).round() / 1e9 + 0.0)
        })
        .collect();
    out.sort_by(|a, b| a.partial_cmp(b).unwrap());
    out
}

#[test]
fn enter_defaults_turn_copies_about_the_cplane_normal() {
    let (mut d, first) = Drive::with(FRONT, &["P0"]);
    assert!(
        first
            .prompt
            .starts_with("Center of polar array. Press Enter to use the CPlane origin"),
        "{}",
        first.prompt
    );
    let r = d.run(&["", "4", ""]);
    assert!(
        r.prompt.starts_with("Press Enter to accept"),
        "{}",
        r.prompt
    );
    let r = d.line("");
    // In Front the normal is world -Y: (2,0,0) visits (0,0,+-2) and (-2,0,0), never Y.
    assert_eq!(
        images(&r, [2.0, 0.0, 0.0]),
        vec![[-2.0, 0.0, 0.0], [0.0, 0.0, -2.0], [0.0, 0.0, 2.0]]
    );
    let effect = r.effect.unwrap();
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
    assert_eq!(done.message, "Created 3 array element(s)");
}

#[test]
fn typed_centre_and_partial_fill_are_exact() {
    let mut d = Drive::new();
    // Centre (10,0,0); 3 items over 90 degrees: 0, 45, 90 about +Z.
    let r = d.run(&["10,0,0", "3", "90", ""]);
    let s = 0.5f64.sqrt() * 5.0;
    let want = |v: [f64; 3]| v.map(|c: f64| (c * 1e9).round() / 1e9 + 0.0);
    assert_eq!(
        images(&r, [15.0, 0.0, 0.0]),
        vec![want([10.0, 5.0, 0.0]), want([10.0 + s, s, 0.0])]
    );
    // A negative fill turns the other way.
    let mut d = Drive::new();
    let r = d.run(&["0,0,0", "2", "-90", ""]);
    assert_eq!(images(&r, [1.0, 0.0, 0.0]), vec![[0.0, -1.0, 0.0]]);
}

#[test]
fn count_refusals_and_retries() {
    for (bad, message) in [
        ("1", "Number must be bigger than or equal to 2"),
        ("0", "Number must be bigger than or equal to 2"),
        ("2.5", ""),
        ("abc", "'abc' is not a number"),
    ] {
        let mut d = Drive::new();
        d.line("");
        let r = d.line(bad);
        assert_eq!(r.transition, Transition::Prompt, "{bad}");
        assert_eq!(r.message, message, "{bad}");
        assert!(r.prompt.starts_with("Number of items"), "{}", r.prompt);
    }
    // Enter at the count has no default: it cancels.
    let mut d = Drive::new();
    d.line("");
    assert_eq!(d.line("").transition, Transition::Cancelled);
}

#[test]
fn zero_fill_and_accept_text_are_refused_by_name() {
    let mut d = Drive::new();
    let r = d.run(&["", "4", "0", ""]);
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(
        r.message,
        "ArrayPolar: fill angle cannot be 0. Nothing was created."
    );
    let mut d = Drive::new();
    let r = d.run(&["", "4", "", "go"]);
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "ArrayPolar: press Enter to accept");
}

#[test]
fn a_clicked_centre_is_taken_as_is() {
    let mut d = Drive::new();
    d.input(Input::Point([0.0, 5.0, 0.0])).unwrap();
    let r = d.run(&["4", "", ""]);
    assert_eq!(
        images(&r, [0.0, 6.0, 0.0]),
        vec![[-1.0, 5.0, 0.0], [0.0, 4.0, 0.0], [1.0, 5.0, 0.0]]
    );
    // A click is refused at every other step.
    let mut d = Drive::new();
    d.line("");
    assert_eq!(
        d.input(Input::Point([1.0; 3])).unwrap_err(),
        Error::Malformed
    );
}

#[test]
fn c_abi_array_polar_state_record() {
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
        command: 31,
        reserved: 0,
        document_revision: 0,
        context: &c,
    };
    let created = unsafe { nc_session_create(&config, &mut reply) };
    assert_eq!(created.status, OK);
    let mut names = [0u8; 8];
    let mut state = ArrayPolarStateRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<ArrayPolarStateRecord>() as u32,
        step_index: 99,
        step_count: 0,
        flags: 99,
        count: 9,
        name_count: 0,
        reserved: 7,
        center: [-1.0; 3],
        fill: -1.0,
        names: names.as_mut_ptr(),
        names_capacity: names.len(),
        names_len: 0,
    };
    assert_eq!(
        unsafe { nc_session_array_polar_state(created.session, &mut state) },
        OK
    );
    assert_eq!(&names[..state.names_len], b"P0");
    assert_eq!((state.step_index, state.step_count), (1, 5));
    assert_eq!((state.flags, state.count, state.fill), (0, 0, 0.0));
    assert_eq!(std::mem::size_of::<ArrayPolarStateRecord>(), 88);
    let _ = (
        ARRAY_POLAR_HAS_CENTER,
        ARRAY_POLAR_HAS_COUNT,
        ARRAY_POLAR_HAS_FILL,
    );
    assert_eq!(nc_session_destroy(created.session), OK);
}

#[test]
fn snapshot_flags_follow_the_answers() {
    let mut d = Drive::new();
    d.run(&["1,2,3", "5"]);
    let s = d.session.array_polar_state().unwrap();
    assert_eq!(
        (s.step_index, s.flags, s.count, s.center),
        (
            3,
            ARRAY_POLAR_HAS_CENTER | ARRAY_POLAR_HAS_COUNT,
            5,
            [1.0, 2.0, 3.0]
        )
    );
    d.line("");
    let s = d.session.array_polar_state().unwrap();
    assert_eq!(
        (s.flags & ARRAY_POLAR_HAS_FILL, s.fill),
        (ARRAY_POLAR_HAS_FILL, 360.0)
    );
}
