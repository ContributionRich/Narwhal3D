//! Independent input/transition traces for the native `Pipe` command family (#231).
//!
//! Expected values are derived from the command's documented flow (start radius, end radius
//! defaulting to the start, "Point for next radius", Esc building the pipe) and the measured
//! behaviour of the retired Python `PipeCmd`, not from the Rust code under test.
use narwhal_command_core::engine::{
    CommandId, EffectKind, Error, Input, Outcome, Payload, Session, Transition,
};
use narwhal_command_core::pipe::{
    Role, PIPE_DIAMETER, PIPE_EFFECT_FIT_RAIL, PIPE_ESCAPE_COMMITS, PIPE_HAS_END, PIPE_HAS_START,
    PIPE_MULTIPLE, PIPE_THICK,
};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_command_core::{
    nc_session_create, nc_session_destroy, nc_session_pipe_state, ContextRecord, PipeStateRecord,
    ReplyRecord, SessionConfig, TextRef, ABI_VERSION, CAPACITY, OK,
};
use narwhal_pure_core::pipe_options::{PipeBlendMode, PipeCapMode};

fn ctx(selection: &[String]) -> Context<'_> {
    Context {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters",
        selection,
    }
}

/// Drives a session; `"@t,d"` feeds a host-resolved rail point, anything else is typed.
struct Drive {
    session: Session,
    request: u64,
    selection: Vec<String>,
}

impl Drive {
    fn new(selection: &[&str]) -> (Self, narwhal_command_core::engine::Reply) {
        let selection: Vec<String> = selection.iter().map(|s| (*s).to_owned()).collect();
        let (session, reply) = Session::new(CommandId::Pipe, 0, &ctx(&selection));
        (
            Self {
                session,
                request: 0,
                selection,
            },
            reply,
        )
    }

    fn input(&mut self, input: Input) -> Result<narwhal_command_core::engine::Reply, Error> {
        self.request += 1;
        let selection = self.selection.clone();
        let (next, reply) = self
            .session
            .feed(self.request, 0, input, &ctx(&selection))?;
        self.session = next;
        Ok(reply)
    }

    fn line(&mut self, line: &str) -> narwhal_command_core::engine::Reply {
        if let Some(rest) = line.strip_prefix('@') {
            let (t, d) = rest.split_once(',').unwrap();
            let (t, d): (f64, f64) = (t.parse().unwrap(), d.parse().unwrap());
            return self
                .input(Input::CurvePoint([10.0 * t, 0.0, 0.0], [t, d, 0.0]))
                .unwrap();
        }
        self.input(Input::Text(line)).unwrap()
    }

    fn run(&mut self, lines: &[&str]) -> narwhal_command_core::engine::Reply {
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

fn request(reply: &narwhal_command_core::engine::Reply) -> narwhal_command_core::pipe::PipeRequest {
    assert_eq!(reply.transition, Transition::Effect, "{}", reply.message);
    let effect = reply.effect.as_ref().unwrap();
    assert_eq!(effect.kind(), EffectKind::CreatePipe);
    match &effect.payload {
        Payload::CreatePipe(r) => r.clone(),
        other => panic!("unexpected payload {other:?}"),
    }
}

fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-12, "{a} != {b}");
}

#[test]
fn default_flow_prompts_enter_defaults_and_constant_flat_pipe() {
    let (mut d, first) = Drive::new(&["R1"]);
    assert_eq!(first.transition, Transition::Prompt);
    assert!(
        first.prompt.starts_with("Start radius <1.000> ( Cap=Flat"),
        "{}",
        first.prompt
    );
    let r = d.line("");
    assert!(r.prompt.starts_with("End radius"), "{}", r.prompt);
    let r = d.line("");
    assert!(
        r.prompt
            .starts_with("Point for next radius. Press Enter for none"),
        "{}",
        r.prompt
    );
    let r = d.line("");
    let req = request(&r);
    assert_eq!(req.names, ["R1"]);
    assert_eq!(req.plan.cap, PipeCapMode::Flat);
    assert_eq!(req.plan.blend, PipeBlendMode::Local);
    assert!(!req.plan.thick && !req.plan.tapered);
    close(req.plan.outer_start, 1.0);
    close(req.plan.outer_end, 1.0);
    assert!(req.stations.is_empty());
    assert_eq!(
        req.rows(),
        vec![[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 0.0, 0.0]]
    );
    let effect = r.effect.unwrap();
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "Pipe_1",
            },
        )
        .unwrap();
    assert_eq!(done.transition, Transition::Done);
    assert_eq!(
        done.message,
        "Created Pipe_1 (radius 1, Flat cap, constant)"
    );
}

#[test]
fn end_radius_defaults_to_the_start_and_a_different_end_tapers() {
    let (mut d, _) = Drive::new(&["R1"]);
    let req = request(&d.run(&["2.5", "", ""]));
    close(req.plan.outer_start, 2.5);
    close(req.plan.outer_end, 2.5);
    assert!(!req.plan.tapered);

    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["ShapeBlending=Global", "1", "3", ""]);
    let req = request(&r);
    assert!(req.plan.tapered);
    assert_eq!(req.plan.blend, PipeBlendMode::Global);
    let effect = r.effect.unwrap();
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "Pipe_1",
            },
        )
        .unwrap();
    assert_eq!(
        done.message,
        "Created Pipe_1 (radius 1 to 3, Flat cap, linear taper)"
    );
}

#[test]
fn diameter_round_cap_thick_walls_and_equal_wall_refusal() {
    let (mut d, _) = Drive::new(&["R1"]);
    let req = request(&d.run(&["Diameter/Radius=Diameter", "Cap=Round", "4", "4", ""]));
    close(req.plan.outer_start, 2.0);
    assert_eq!(req.plan.cap, PipeCapMode::Round);

    // Swapped inner/outer walls in Diameter mode order to inner 1, outer 3.
    let (mut d, _) = Drive::new(&["R1"]);
    let req = request(&d.run(&[
        "Thick=Yes",
        "Diameter/Radius=Diameter",
        "2",
        "6",
        "2",
        "6",
        "",
    ]));
    assert!(req.plan.thick);
    close(req.plan.outer_start, 3.0);
    close(req.plan.inner_start, 1.0);
    assert_eq!(req.rows()[0], [1.0, 0.0, 1.0]);

    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["Thick=Yes", "2", "2", "2", "2", ""]);
    assert_eq!(r.transition, Transition::Cancelled);
    assert!(r.effect.is_none());
    assert_eq!(
        r.message,
        "Pipe: Thick pipe inner and outer wall sizes must differ"
    );
}

#[test]
fn thick_prompts_and_second_wall_enter_defaults() {
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["Thick=Yes", "4"]);
    assert!(
        r.prompt.starts_with("Second start radius <2.000>"),
        "{}",
        r.prompt
    );
    // Enter: second start = 2; end = 4; second end = the second start.
    let r = d.run(&["", "", "", ""]);
    let req = request(&r);
    close(req.plan.outer_start, 4.0);
    close(req.plan.inner_start, 2.0);
    close(req.plan.outer_end, 4.0);
    close(req.plan.inner_end, 2.0);
    assert!(!req.plan.tapered);
}

#[test]
fn multiple_rails_in_one_effect_and_option_timing_refusals() {
    let (mut d, first) = Drive::new(&[]);
    assert!(
        first.prompt.starts_with("Select curves to pipe"),
        "{}",
        first.prompt
    );
    let r = d.run(&["Multiple=Yes", "R1", "R2", "", "1.5", "1.5", ""]);
    let req = request(&r);
    assert_eq!(req.names, ["R1", "R2"]);
    let effect = r.effect.unwrap();
    // A name count that does not match the rails is not a coherent publication.
    assert_eq!(
        d.session
            .resolve(
                r.request,
                effect.id,
                Outcome::Applied {
                    revision: 1,
                    text: "Pipe_1",
                },
            )
            .unwrap_err(),
        Error::Malformed
    );
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "Pipe_1, Pipe_2",
            },
        )
        .unwrap();
    assert_eq!(
        done.message,
        "Created 2 pipe(s) (radius 1.5, Flat cap, constant)"
    );

    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.line("Multiple=Yes");
    assert_eq!(
        r.message,
        "Pipe: Multiple must be set before selecting curves"
    );
    let r = d.run(&["2", "Thick=Yes"]);
    assert_eq!(r.message, "Pipe: Thick must be set before entering radii");
    let snap = d.session.pipe_state().unwrap();
    assert_eq!(snap.flags & (PIPE_THICK | PIPE_MULTIPLE), 0);
    // Repeating the current value is accepted at any step.
    let r = d.line("Thick=No");
    assert_eq!(r.message, "Pipe: Thick=No");
    assert!(!request(&d.run(&["2", ""])).plan.thick);
}

#[test]
fn declared_options_are_refused_by_name_and_add_nothing() {
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["Output=SubD", "1", "1", ""]);
    assert_eq!(r.transition, Transition::Cancelled);
    assert!(r.effect.is_none());
    assert_eq!(
        r.message,
        "Pipe: the Output=SubD option is not implemented yet"
    );
}

/// #60: ChainEdges takes surface edges until Enter and makes them one rail, as in Sweep1.
#[test]
fn chain_edges_makes_one_rail_of_the_picked_edges() {
    for thick in [false, true] {
        let (mut d, first) = Drive::new(&[]);
        assert!(
            !first.prompt.contains("ChainContinuity"),
            "{}",
            first.prompt
        );
        if thick {
            let r = d.line("Thick=Yes");
            assert!(!r.prompt.contains("Direction="), "{}", r.prompt);
        }
        assert_eq!(d.session.sweep_chain(), None);
        let r = d.line("ChainEdges");
        assert_eq!(
            r.prompt,
            "Select edges for the rail. Press Enter when done ( ChainContinuity=Tangency  Direction=Both ):"
        );
        assert_eq!(d.session.sweep_chain(), Some((true, [true, true])));
        d.line("Direction=Forward");
        assert_eq!(d.session.sweep_chain(), Some((true, [false, true])));
        let r = d.line("");
        assert_eq!(r.message, "Pipe: pick the surface edges of the rail");
        let r = d.line("ChainEdges");
        assert_eq!(
            r.message,
            "Pipe: pick the surface edges of the rail, then press Enter"
        );
        d.line("o#edge3");
        d.line("other#edge1");
        let r = d.line("");
        assert_eq!(
            r.message,
            "Pipe: ChainEdges takes the edges of one surface or solid"
        );
        // The picks start again.
        d.line("o#edge3");
        d.line("o#edge1");
        let r = d.line("");
        assert!(
            r.prompt.starts_with("Start radius <1.000> ( Cap="),
            "{}",
            r.prompt
        );
        assert!(!r.prompt.contains("ChainContinuity"), "{}", r.prompt);
        assert_eq!(d.session.sweep_chain(), None);
        let r = d.line("ChainEdges");
        assert_eq!(
            r.message,
            "Pipe: ChainEdges picks a rail; the rail is already chosen"
        );
        let sizes: &[&str] = if thick {
            &["2", "1", "2", "1", ""]
        } else {
            &["2", "2", ""]
        };
        assert_eq!(request(&d.run(sizes)).names, ["o#edge3|o#edge1"]);
    }
}

/// #60: with Thick a point along the rail asks for both walls, in either order, as the ends do.
#[test]
fn thick_stations_ask_for_both_walls() {
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["Thick=Yes", "4", "2", "5", "3", "@0.5,0"]);
    // The first wall defaults to the end, the second to the second end.
    assert!(
        r.prompt.starts_with("Radius at point <5.000> ("),
        "{}",
        r.prompt
    );
    assert_eq!(d.session.pipe_state().unwrap().role, Role::StationSize);
    let r = d.line("2.5");
    assert!(
        r.prompt.starts_with("Second radius at point <3.000> ("),
        "{}",
        r.prompt
    );
    let s = d.session.pipe_state().unwrap();
    assert_eq!((s.role, s.station_count), (Role::SecondStationSize, 0));
    assert_eq!(s.flags & PIPE_ESCAPE_COMMITS, 0);
    // Equal walls are refused and the point keeps waiting for its second wall.
    let r = d.line("2.5");
    assert_eq!(
        r.message,
        "Pipe: Thick pipe inner and outer wall sizes must differ"
    );
    assert_eq!(
        d.session.pipe_state().unwrap().role,
        Role::SecondStationSize
    );
    let r = d.line("6");
    assert_eq!(r.message, "Pipe: added station radii 2.5 and 6 at 0.5000");
    // An earlier point, by picked distances; each wall's default is the last point's.
    let r = d.line("@0.25,0");
    assert!(
        r.prompt.starts_with("Radius at point <2.500> ("),
        "{}",
        r.prompt
    );
    let r = d.line("@0,5");
    assert!(
        r.prompt.starts_with("Second radius at point <6.000> ("),
        "{}",
        r.prompt
    );
    d.line("1");
    let r = d.line("");
    let req = request(&r);
    assert_eq!(req.stations, vec![(0.25, 5.0), (0.5, 6.0)]);
    assert_eq!(req.inner_stations, vec![1.0, 2.5]);
    assert_eq!(&req.rows()[3..], &[[0.25, 5.0, 1.0], [0.5, 6.0, 2.5]]);
    let effect = r.effect.unwrap();
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "Pipe_1",
            },
        )
        .unwrap();
    assert_eq!(
        done.message,
        "Created Pipe_1 (outer 4..5, inner 2..3, 2 station(s), Flat cap, Local piecewise S-curve blend)"
    );

    // As diameters: the same walls, halved.
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&[
        "Thick=Yes",
        "Diameter/Radius=Diameter",
        "4",
        "2",
        "4",
        "2",
        "@0.5,0",
        "3",
    ]);
    assert!(
        r.prompt.starts_with("Second diameter at point <2.000> ("),
        "{}",
        r.prompt
    );
    let req = request(&d.run(&["6", ""]));
    assert_eq!(req.stations, vec![(0.5, 3.0)]);
    assert_eq!(req.inner_stations, vec![1.5]);
}

#[test]
fn fit_rail_is_a_yes_no_option_the_effect_carries() {
    let (mut d, first) = Drive::new(&["R1"]);
    assert!(first.prompt.contains("FitRail=No"), "{}", first.prompt);
    assert!(!request(&d.run(&["1", "1", ""])).fit_rail);
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.line("FitRail=Yes");
    assert!(r.prompt.contains("FitRail=Yes"), "{}", r.prompt);
    let req = request(&d.run(&["1", "1", ""]));
    assert!(req.fit_rail && req.inner_stations.is_empty());
    assert_eq!(req.rows()[0], [1.0, 0.0, f64::from(PIPE_EFFECT_FIT_RAIL)]);
}

#[test]
fn radius_stations_sort_refuse_duplicates_and_rail_ends() {
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["1", "1", "@0.8,4"]);
    assert!(
        r.prompt.starts_with("Radius at point <1.000>"),
        "{}",
        r.prompt
    );
    assert_eq!(d.session.pipe_state().unwrap().role, Role::StationSize);
    assert_eq!(
        d.session.pipe_state().unwrap().flags & PIPE_ESCAPE_COMMITS,
        0
    );
    let r = d.line("3");
    assert_eq!(r.message, "Pipe: added station radius 3 at 0.8000");
    let r = d.line("@0.8,0");
    assert_eq!(r.message, "Pipe: duplicate radius station along the rail");
    let r = d.line("@0,0");
    assert_eq!(r.message, "Pipe: duplicate radius station along the rail");
    // A picked size is the distance from the rail; the default is the last station.
    let r = d.line("@0.2,0");
    assert!(
        r.prompt.starts_with("Radius at point <3.000>"),
        "{}",
        r.prompt
    );
    let r = d.line("@0.2,1.5");
    assert_eq!(r.message, "Pipe: added station radius 1.5 at 0.2000");
    assert_eq!(d.session.pipe_state().unwrap().station_count, 2);
    let r = d.line("");
    let req = request(&r);
    assert_eq!(req.stations, vec![(0.2, 1.5), (0.8, 3.0)]);
    assert_eq!(req.rows()[2], [0.0, 2.0, 0.0]);
    assert_eq!(&req.rows()[3..], &[[0.2, 1.5, 0.0], [0.8, 3.0, 0.0]]);
    let effect = r.effect.unwrap();
    let (_, done) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Applied {
                revision: 1,
                text: "Pipe_1",
            },
        )
        .unwrap();
    assert_eq!(
        done.message,
        "Created Pipe_1 (radius 1 to 1, 2 station(s), Flat cap, Local piecewise S-curve blend)"
    );

    // The size default is the last station ALONG the rail, not the last one entered.
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["1", "1", "@0.8,0", "3", "@0.2,0", "1.5", "@0.5,0"]);
    assert!(
        r.prompt.starts_with("Radius at point <3.000>"),
        "{}",
        r.prompt
    );

    // A non-positive station size is refused and the station stays pending.
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["1", "1", "@0.5,1", "0"]);
    assert_eq!(
        r.message,
        "Pipe: radius/diameter must be finite and positive"
    );
    assert_eq!(d.session.pipe_state().unwrap().role, Role::StationSize);
}

#[test]
fn diameter_switch_keeps_entered_sizes_and_picked_sizes_are_rail_distances() {
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["4", "Diameter/Radius=Diameter"]);
    assert_eq!(r.message, "Pipe: size input is diameter");
    assert!(r.prompt.starts_with("End diameter ("), "{}", r.prompt);
    let req = request(&d.run(&["8", ""]));
    close(req.plan.outer_start, 4.0);
    assert!(!req.plan.tapered);

    // A pick 2.5 from the rail is radius 2.5 in either size mode.
    for mode in ["Diameter/Radius=Radius", "Diameter/Radius=Diameter"] {
        let (mut d, _) = Drive::new(&["R1"]);
        let req = request(&d.run(&[mode, "@0,2.5", "", ""]));
        close(req.plan.outer_start, 2.5);
        close(req.plan.outer_end, 2.5);
    }
}

#[test]
fn snapshot_reports_role_flags_sizes_and_escape_commit_point() {
    let (mut d, _) = Drive::new(&["R1"]);
    let s = d.session.pipe_state().unwrap();
    assert_eq!((s.role, s.step_index, s.step_count), (Role::Start, 1, 4));
    assert_eq!(s.names, ["R1"]);
    assert_eq!(s.flags & (PIPE_HAS_START | PIPE_ESCAPE_COMMITS), 0);
    d.run(&["Diameter/Radius=Diameter", "6"]);
    let s = d.session.pipe_state().unwrap();
    assert_eq!(s.role, Role::End);
    assert_ne!(s.flags & PIPE_DIAMETER, 0);
    assert_ne!(s.flags & PIPE_HAS_START, 0);
    close(s.start_radius, 3.0);
    d.line("2");
    let s = d.session.pipe_state().unwrap();
    assert_eq!(s.role, Role::StationPoint);
    assert_ne!(s.flags & PIPE_HAS_END, 0);
    close(s.end_radius, 1.0);
    assert_ne!(s.flags & PIPE_ESCAPE_COMMITS, 0);
}

#[test]
fn cancel_bare_picks_and_failed_publication() {
    let (mut d, _) = Drive::new(&["R1"]);
    assert_eq!(
        d.input(Input::Point([1.0, 2.0, 0.0])).unwrap_err(),
        Error::Unsupported
    );
    let r = d.input(Input::Cancel).unwrap();
    assert_eq!(r.transition, Transition::Cancelled);
    assert_eq!(r.message, "Pipe cancelled");

    // Nothing selected: a typed point at the radius step needs the host's rail query.
    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.line("w2,2.5,0");
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(
        r.message,
        "Pipe: there is no rail to measure the radius from"
    );

    let (mut d, _) = Drive::new(&["R1"]);
    let r = d.run(&["1", "", ""]);
    let effect = r.effect.unwrap();
    let (_, failed) = d
        .session
        .resolve(
            r.request,
            effect.id,
            Outcome::Failed {
                revision: 0,
                reason: "Pipe: no object named 'R1'",
            },
        )
        .unwrap();
    assert_eq!(failed.transition, Transition::Failed);
    assert_eq!(failed.message, "Error: Pipe: no object named 'R1'");
}

#[test]
fn c_abi_pipe_state_record() {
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
    let rail = b"Rail";
    let selection = [TextRef {
        text: rail.as_ptr(),
        len: rail.len(),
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
        command: 28,
        reserved: 0,
        document_revision: 0,
        context: &c,
    };
    let created = unsafe { nc_session_create(&config, &mut reply) };
    assert_eq!(created.status, OK);
    let mut names = [0u8; 2];
    let mut state = PipeStateRecord {
        version: ABI_VERSION,
        size: std::mem::size_of::<PipeStateRecord>() as u32,
        role: 99,
        step_index: 99,
        step_count: 0,
        pending_option: 99,
        flags: 99,
        cap: 99,
        blend: 99,
        station_count: 99,
        name_count: 0,
        reserved: 0,
        start_radius: -1.0,
        end_radius: -1.0,
        names: names.as_mut_ptr(),
        names_capacity: names.len(),
        names_len: 0,
    };
    assert_eq!(
        unsafe { nc_session_pipe_state(created.session, &mut state) },
        CAPACITY
    );
    assert_eq!(state.names_len, 4);
    let mut names = [0u8; 4];
    state.names = names.as_mut_ptr();
    state.names_capacity = 4;
    assert_eq!(
        unsafe { nc_session_pipe_state(created.session, &mut state) },
        OK
    );
    assert_eq!(&names, b"Rail");
    assert_eq!((state.role, state.step_index, state.step_count), (1, 1, 4));
    assert_eq!((state.cap, state.blend, state.pending_option), (1, 0, 0));
    assert_eq!((state.flags, state.station_count), (0, 0));
    assert_eq!(std::mem::size_of::<PipeStateRecord>(), 88);
    assert_eq!(nc_session_destroy(created.session), OK);
}

/// Reference help (Pipe): "If the curve is closed, pick the radius for the pipe". The host
/// reports a closed rail: one radius is asked (relabelled), the end radius equals it, and
/// the next prompt is the station loop; Thick=Yes asks both walls once.
#[test]
fn a_closed_rail_asks_one_radius() {
    let (mut d, _) = Drive::new(&["C1"]);
    d.session.set_pipe_closed_rail(true);
    let p = d.session.current_prompt();
    assert!(p.starts_with("Radius <1.000>"), "{p}");
    let r = d.line("2.5");
    assert!(
        r.prompt
            .starts_with("Point for next radius. Press Enter for none"),
        "{}",
        r.prompt
    );
    let req = request(&d.line(""));
    close(req.plan.outer_start, 2.5);
    close(req.plan.outer_end, 2.5);
    assert!(!req.plan.tapered);

    let (mut d, _) = Drive::new(&["C1"]);
    d.line("Thick=Yes");
    d.session.set_pipe_closed_rail(true);
    let r = d.line("2");
    assert!(r.prompt.starts_with("Second start radius"), "{}", r.prompt);
    let r = d.line("1");
    assert!(
        r.prompt.starts_with("Point for next radius"),
        "{}",
        r.prompt
    );
    let req = request(&d.line(""));
    close(req.plan.outer_start, 2.0);
    close(req.plan.outer_end, 2.0);

    // A point on a closed hollow pipe takes both walls, offered as they are at the start.
    let (mut d, _) = Drive::new(&["C1"]);
    d.line("Thick=Yes");
    d.session.set_pipe_closed_rail(true);
    d.run(&["2", "1"]);
    let r = d.line("@0.5,0");
    assert!(
        r.prompt.starts_with("Radius at point <2.000>"),
        "{}",
        r.prompt
    );
    let r = d.line("3");
    assert!(
        r.prompt.starts_with("Second radius at point <1.000>"),
        "{}",
        r.prompt
    );

    // Without the report (an open rail) the end radius is still asked.
    let (mut d, _) = Drive::new(&["C1"]);
    let r = d.line("2");
    assert!(r.prompt.starts_with("End radius"), "{}", r.prompt);
}
