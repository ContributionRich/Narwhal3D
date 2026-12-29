//! Independent input/transition traces for the native `Revolve` command family (#52).
//!
//! Expected values come from the command's documented flow (profile, axis start, axis end or
//! Enter for the CPlane Z direction, start angle <0>, revolution angle <360>, FullCircle) and
//! the measured behaviour of the retired Python `RevolveCmd`, not from the Rust code under
//! test.
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Reply, Session, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::revolve::{
    pick_angle, RevolveRequest, REVOLVE_DELETE_INPUT, REVOLVE_FULL_CIRCLE, REVOLVE_HAS_AXIS_END,
    REVOLVE_HAS_AXIS_START, REVOLVE_HAS_START_ANGLE, REVOLVE_SPLIT_AT_TANGENTS,
};
use narwhal_command_core::{
    nc_session_create, nc_session_destroy, nc_session_revolve_state, ContextRecord, ReplyRecord,
    RevolveStateRecord, SessionConfig, TextRef, ABI_VERSION, CAPACITY, OK,
};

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
        let (session, reply) = Session::new(CommandId::Revolve, 0, &ctx_with(&selection, cplane));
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

    /// A host-resolved angle pick: `point` with the zero direction `zero`.
    fn pick(&mut self, point: [f64; 3], zero: [f64; 3]) -> Reply {
        self.input(Input::CurvePoint(point, zero)).unwrap()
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

fn request(reply: &Reply) -> RevolveRequest {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreateRevolve);
    match &effect.payload {
        Payload::CreateRevolve(r) => r.clone(),
        other => panic!("unexpected payload {other:?}"),
    }
}

fn angles(r: &RevolveRequest) -> (f64, f64, f64) {
    (
        r.angles.start_deg,
        r.angles.end_deg,
        r.angles.revolution_deg,
    )
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}

#[test]
fn default_flow_prompts_enter_defaults_and_applied_message() {
    let (mut d, first) = Drive::new(&["Prof"]);
    assert_eq!(first.transition, Transition::Prompt);
    assert!(
        first.prompt.starts_with("Start of revolve axis"),
        "{}",
        first.prompt
    );
    let r = d.line("0,0,0");
    assert!(r.prompt.starts_with("End of revolve axis"), "{}", r.prompt);
    let r = d.line("0,0,1");
    assert!(r.prompt.starts_with("Start angle <0>"), "{}", r.prompt);
    let r = d.line("");
    assert!(
        r.prompt.starts_with("Revolution angle <360>"),
        "{}",
        r.prompt
    );
    let r = d.line("");
    let req = request(&r);
    assert_eq!(req.name, "Prof");
    assert_eq!(req.axis, [[0.0; 3], [0.0, 0.0, 1.0]]);
    assert_eq!(angles(&req), (0.0, 360.0, 360.0));
    assert!(!req.split_at_tangents && !req.delete_input);
    assert_eq!(
        req.rows(),
        vec![
            [0.0; 3],
            [0.0, 0.0, 1.0],
            [0.0, 360.0, 360.0],
            [0.0, 0.0, 0.0]
        ]
    );
    let effect = r.effect.unwrap();
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "Revolved1",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(done.message, "Created Revolved1 (360 deg)");
}

#[test]
fn typed_curve_name_and_typed_angles() {
    let (mut d, first) = Drive::new(&[]);
    assert!(first.prompt.starts_with("Curve ("), "{}", first.prompt);
    let req = request(&d.run(&["Prof", "1,2,3", "1,2,8", "30", "90"]));
    assert_eq!(req.name, "Prof");
    assert_eq!(req.axis, [[1.0, 2.0, 3.0], [1.0, 2.0, 8.0]]);
    assert_eq!(angles(&req), (30.0, 120.0, 90.0));
    // Empty Enter at the curve or axis start cancels.
    let (mut d, _) = Drive::new(&[]);
    let r = d.line("");
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "Revolve cancelled");
}

#[test]
fn enter_at_axis_end_uses_the_active_cplane_z_direction() {
    // A CPlane whose Z is world -Y: Enter at the axis end steps one unit along it.
    let front = CPlane {
        origin: [0.0; 3],
        x: [1.0, 0.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [0.0, -1.0, 0.0],
    };
    let (mut d, _) = Drive::with_cplane(&["Prof"], front);
    let req = request(&d.run(&["w2,3,4", "", "", "-45"]));
    assert_eq!(req.axis, [[2.0, 3.0, 4.0], [2.0, 2.0, 4.0]]);
    assert_eq!(angles(&req), (0.0, -45.0, -45.0));
}

#[test]
fn revolution_angle_range_reprompts_and_start_is_free() {
    let (mut d, _) = Drive::new(&["Prof"]);
    d.run(&["0,0,0", "0,0,1", "0"]);
    for bad in ["0", "400", "-361"] {
        let r = d.line(bad);
        assert_eq!(r.transition, Transition::Prompt);
        assert_eq!(
            r.message,
            "Revolve: revolution angle must be in (0, 360] degrees (non-zero)"
        );
        assert!(r.prompt.starts_with("Revolution angle"), "{}", r.prompt);
    }
    let req = request(&d.line("-360"));
    assert_eq!(angles(&req), (0.0, -360.0, -360.0));

    // A start angle outside one turn is accepted as typed.
    let (mut d, _) = Drive::new(&["Prof"]);
    let req = request(&d.run(&["0,0,0", "0,0,1", "400", "10"]));
    assert_eq!(angles(&req), (400.0, 410.0, 10.0));
}

#[test]
fn full_circle_before_the_axis_at_the_start_and_at_the_revolution() {
    // Chosen before the axis is complete: says so, then commits when the axis completes.
    let (mut d, _) = Drive::new(&["Prof"]);
    let r = d.line("FullCircle");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(
        r.message,
        "Revolve: FullCircle mode (360 deg once axis is defined)"
    );
    let req = request(&d.run(&["0,0,0", "0,0,1"]));
    assert_eq!(angles(&req), (0.0, 360.0, 360.0));

    // ... including when the axis end is the Enter default.
    let (mut d, _) = Drive::new(&["Prof"]);
    let req = request(&d.run(&["FullCircle", "0,0,0", ""]));
    assert_eq!(req.axis, [[0.0; 3], [0.0, 0.0, 1.0]]);
    assert_eq!(angles(&req), (0.0, 360.0, 360.0));

    // At the start angle: commits (0, 360) at once.
    let (mut d, _) = Drive::new(&["Prof"]);
    let req = request(&d.run(&["0,0,0", "0,0,1", "FullCircle"]));
    assert_eq!(angles(&req), (0.0, 360.0, 360.0));

    // At the revolution angle: keeps the entered start (30 -> 390).
    let (mut d, _) = Drive::new(&["Prof"]);
    let req = request(&d.run(&["0,0,0", "0,0,1", "30", "FullCircle"]));
    assert_eq!(angles(&req), (30.0, 390.0, 360.0));
}

#[test]
fn options_split_delete_and_refused_output_and_deformable() {
    let (mut d, _) = Drive::new(&["Prof"]);
    let r = d.line("Output");
    assert_eq!(r.transition, Transition::Prompt);
    let r = d.line("SubD");
    assert_eq!(r.message, "Revolve: Output=SubD is not implemented yet");
    let r = d.line("Deformable=Yes");
    assert_eq!(
        r.message,
        "Revolve: the Deformable option is not implemented yet"
    );
    let r = d.line("SplitAtTangents=Yes");
    assert_eq!(r.message, "SplitAtTangents=Yes");
    let r = d.line("DeleteInput");
    assert_eq!(r.message, "DeleteInput=Yes");
    let snap = d.session.revolve_state().unwrap();
    assert_eq!(snap.flags, REVOLVE_DELETE_INPUT | REVOLVE_SPLIT_AT_TANGENTS);
    let req = request(&d.run(&["0,0,0", "0,0,1", "", "90"]));
    assert!(req.split_at_tangents && req.delete_input);
    assert_eq!(req.rows()[3], [3.0, 0.0, 0.0]);
    assert_eq!(angles(&req), (0.0, 90.0, 90.0));
}

#[test]
fn picked_angles_are_measured_about_the_axis_from_the_zero_direction() {
    // Axis +Z through the origin, profile on +X: a pick on +Y is +90 (right-handed).
    assert_eq!(
        pick_angle([0.0; 3], [0.0, 0.0, 5.0], [1.0, 0.0, 0.0], [0.0, 3.0, 9.0]),
        Ok(Some(90.0))
    );
    // The zero direction is flattened onto the plane across the axis first.
    let a = pick_angle(
        [0.0; 3],
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 7.0],
        [-1.0, -1.0, 0.0],
    )
    .unwrap()
    .unwrap();
    close(a, -135.0);
    // A point on the axis has no angle; a degenerate axis or zero direction is malformed.
    assert_eq!(
        pick_angle([0.0; 3], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 0.0, 4.0]),
        Ok(None)
    );
    assert_eq!(
        pick_angle([0.0; 3], [0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
        Err(Error::Malformed)
    );
    assert_eq!(
        pick_angle([0.0; 3], [0.0, 0.0, 1.0], [0.0, 0.0, 2.0], [1.0, 1.0, 0.0]),
        Err(Error::Malformed)
    );

    // MEASURED (research_preview_14 P54): a picked revolution is measured from the start.
    let (mut d, _) = Drive::new(&["Prof"]);
    d.run(&["0,0,0", "0,0,1"]);
    let r = d.pick([0.0, 2.0, 0.0], [1.0, 0.0, 0.0]);
    assert!(r.prompt.starts_with("Revolution angle"), "{}", r.prompt);
    assert_eq!(d.session.revolve_state().unwrap().start_angle, 90.0);
    let r = d.pick([0.0, 0.0, 3.0], [1.0, 0.0, 0.0]);
    assert_eq!(
        r.message,
        "Revolve: that point is on the axis -- pick off it"
    );
    let r = d.pick([0.0, 5.0, 0.0], [1.0, 0.0, 0.0]);
    assert_eq!(r.message, "Revolve: the revolution angle must not be 0");
    let req = request(&d.pick([-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]));
    assert_eq!(angles(&req), (90.0, 180.0, 90.0));
}

#[test]
fn picks_need_the_host_and_are_refused_where_they_do_not_belong() {
    let (mut d, _) = Drive::new(&["Prof"]);
    // An angle pick before the axis exists is malformed.
    assert_eq!(
        d.input(Input::CurvePoint([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]))
            .unwrap_err(),
        Error::Malformed
    );
    // A click is a point at the axis steps ...
    d.input(Input::Point([0.0; 3])).unwrap();
    let r = d.input(Input::Point([0.0, 0.0, 2.0])).unwrap();
    assert!(r.prompt.starts_with("Start angle"), "{}", r.prompt);
    // ... but an angle needs the profile, which only the host reaches.
    assert_eq!(
        d.input(Input::Point([1.0, 1.0, 0.0])).unwrap_err(),
        Error::Unsupported
    );
    let r = d.line("1,1,0");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(
        r.message,
        "Revolve: there is no profile to measure the angle from"
    );
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
}

#[test]
fn snapshot_reports_axis_start_angle_and_flags() {
    let (mut d, _) = Drive::new(&["Prof"]);
    let s = d.session.revolve_state().unwrap();
    assert_eq!((s.step_index, s.step_count, s.flags), (1, 5, 0));
    assert_eq!(s.names, ["Prof"]);
    d.run(&["FullCircle", "1,2,3"]);
    let s = d.session.revolve_state().unwrap();
    assert_eq!(s.flags, REVOLVE_FULL_CIRCLE | REVOLVE_HAS_AXIS_START);
    assert_eq!(s.axis_start, [1.0, 2.0, 3.0]);

    let (mut d, _) = Drive::new(&["Prof"]);
    d.run(&["0,0,0", "0,0,1", "15"]);
    let s = d.session.revolve_state().unwrap();
    assert_eq!(
        s.flags,
        REVOLVE_HAS_AXIS_START | REVOLVE_HAS_AXIS_END | REVOLVE_HAS_START_ANGLE
    );
    assert_eq!((s.axis_end, s.start_angle), ([0.0, 0.0, 1.0], 15.0));
    d.line("Output");
    assert_eq!(d.session.revolve_state().unwrap().pending_option, Some(0));
}

#[test]
fn failed_publication_and_bad_applied_text() {
    let (mut d, _) = Drive::new(&["Prof"]);
    let r = d.run(&["0,0,0", "0,0,1", "FullCircle"]);
    let effect = r.effect.clone().unwrap();
    assert!(d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "A, B",
            },
        )
        .is_err());
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Failed {
                revision: 0,
                reason: "No curve named 'Prof'",
            },
        )
        .unwrap();
    assert_ne!(done.transition, Transition::Done);
}

#[test]
fn c_abi_revolve_state_record() {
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
    let prof = b"Prof";
    let selection = [TextRef {
        text: prof.as_ptr(),
        len: prof.len(),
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
        command: 29,
        reserved: 0,
        document_revision: 0,
        context: &c,
    };
    let created = unsafe { nc_session_create(&config, &mut reply) };
    assert_eq!(created.status, OK);
    let mut names = [0u8; 2];
    let mut state = RevolveStateRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<RevolveStateRecord>() as u32,
        step_index: 99,
        step_count: 0,
        pending_option: 99,
        flags: 99,
        name_count: 0,
        reserved: 0,
        axis_start: [-1.0; 3],
        axis_end: [-1.0; 3],
        start_angle: -1.0,
        names: names.as_mut_ptr(),
        names_capacity: names.len(),
        names_len: 0,
    };
    assert_eq!(
        unsafe { nc_session_revolve_state(created.session, &mut state) },
        CAPACITY
    );
    assert_eq!(state.names_len, 4);
    let mut names = [0u8; 4];
    state.names = names.as_mut_ptr();
    state.names_capacity = 4;
    assert_eq!(
        unsafe { nc_session_revolve_state(created.session, &mut state) },
        OK
    );
    assert_eq!(&names, b"Prof");
    assert_eq!(
        (state.step_index, state.step_count, state.pending_option),
        (1, 5, 0)
    );
    assert_eq!((state.flags, state.name_count), (0, 1));
    assert_eq!(state.axis_start, [0.0; 3]);
    assert_eq!(std::mem::size_of::<RevolveStateRecord>(), 112);
    assert_eq!(nc_session_destroy(created.session), OK);
}

/// AskForStartAngle (documented): Yes (the default) asks the start angle; No starts at
/// the profile (0) and goes straight from the axis to the revolution angle, also when it
/// is switched off at the start-angle prompt itself.
#[test]
fn ask_for_start_angle_no_skips_the_start_angle_prompt() {
    let (mut d, first) = Drive::new(&["Prof"]);
    assert!(
        first.prompt.contains("AskForStartAngle=Yes"),
        "{}",
        first.prompt
    );
    d.line("AskForStartAngle=No");
    d.line("0,0,0");
    let r = d.line("0,0,1");
    assert!(
        r.prompt.starts_with("Revolution angle <360>"),
        "{}",
        r.prompt
    );
    let req = request(&d.line("90"));
    assert_eq!(angles(&req), (0.0, 90.0, 90.0));
    // Switched off at the start-angle prompt: that prompt is left at once.
    let (mut d, _) = Drive::new(&["Prof"]);
    d.line("0,0,0");
    let r = d.line("0,0,1");
    assert!(r.prompt.starts_with("Start angle <0>"), "{}", r.prompt);
    let r = d.line("AskForStartAngle=No");
    assert!(
        r.prompt.starts_with("Revolution angle <360>"),
        "{}",
        r.prompt
    );
    let req = request(&d.line("45"));
    assert_eq!(angles(&req), (0.0, 45.0, 45.0));
}

/// MEASURED (live): the start-angle prompt lists AskForStartAngle after FullCircle, the
/// revolution-angle prompt drops it, and the revolution is relative to the start angle.
#[test]
fn angle_prompts_list_options_in_order_and_revolution_is_relative() {
    let (mut d, _) = Drive::new(&["Prof"]);
    d.line("0,0,0");
    let r = d.line("0,0,1");
    assert_eq!(
        r.prompt,
        "Start angle <0> ( Output=Surface  DeleteInput=No  FullCircle  AskForStartAngle=Yes  SplitAtTangents=No  Deformable=No ):"
    );
    let r = d.line("30");
    assert_eq!(
        r.prompt,
        "Revolution angle <360> ( Output=Surface  DeleteInput=No  FullCircle  SplitAtTangents=No  Deformable=No ):"
    );
    let req = request(&d.line("90"));
    assert_eq!(angles(&req), (30.0, 120.0, 90.0));
}
