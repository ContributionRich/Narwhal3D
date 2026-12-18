//! Parity of the native surface sessions with their Python twins (`commands.py`
//! `PlanarSrfCmd`, `EdgeSrfCmd`, `ExtrudeSrfCmd`, `ExtrudeCrvToPointCmd`,
//! `ExtrudeCrvTaperedCmd`, `OffsetSrfCmd`; `solid_commands.py` `CapCmd`, `Sweep1Cmd`):
//! the same prompts, option defaults and effect inputs.
use narwhal_command_core::engine::{CommandId, Input, Payload, Session, Transition};
use narwhal_command_core::protocol::Context;
use narwhal_command_core::surface_cmds::{self as sc, SurfaceRequest};

fn run(id: CommandId, inputs: &[Input]) -> (Vec<String>, Option<SurfaceRequest>, String) {
    let ctx = Context::default();
    let (mut s, reply) = Session::new(id, 1, &ctx);
    let mut prompts = vec![reply.prompt];
    let mut last = String::new();
    for (i, input) in inputs.iter().enumerate() {
        let (next, reply) = s.feed(i as u64 + 1, 1, *input, &ctx).unwrap();
        s = next;
        last = reply.message.clone();
        if reply.transition == Transition::Effect {
            let Payload::Surface(r) = reply.effect.unwrap().payload else {
                panic!("a surface effect")
            };
            return (prompts, Some(r), last);
        }
        prompts.push(reply.prompt);
    }
    (prompts, None, last)
}

#[test]
fn prompts_match_the_python_commands() {
    let first = |id| run(id, &[]).0[0].clone();
    assert!(first(CommandId::PlanarSrf).starts_with("Select planar curves to build surface"));
    assert!(first(CommandId::EdgeSrf).starts_with("Select 2, 3, or 4 open curves"));
    assert!(first(CommandId::Cap).starts_with("Select objects to cap"));
    assert!(first(CommandId::ExtrudeSrf).starts_with("Select surfaces to Extrude"));
    assert!(first(CommandId::ExtrudeCrvToPoint).starts_with("Select curve to extrude"));
    assert!(first(CommandId::Sweep1).starts_with("Select rail"));
    assert!(first(CommandId::OffsetSrf).starts_with("Select surfaces or polysurfaces to offset"));
}

#[test]
fn defaults_and_inputs_match_python() {
    // ExtrudeCrvToPoint: Solid defaults Yes, DeleteInput No (MEASURED).
    let (p, r, _) = run(
        CommandId::ExtrudeCrvToPoint,
        &[Input::Text("id1"), Input::Point([0.0, 0.0, 6.0])],
    );
    assert!(p[1].starts_with("Point to extrude to"), "{p:?}");
    let r = r.unwrap();
    assert_eq!(
        (r.point, r.flags),
        (Some([0.0, 0.0, 6.0]), sc::SURFACE_SOLID)
    );
    // ExtrudeSrf: Solid defaults No.
    let r = run(
        CommandId::ExtrudeSrf,
        &[Input::Text("id2"), Input::Text("3")],
    )
    .1
    .unwrap();
    assert_eq!((r.distance, r.flags), (3.0, 0));
    // ExtrudeCrvTapered: DraftAngle 5, Corners Sharp, Solid Yes.
    let r = run(
        CommandId::ExtrudeCrvTapered,
        &[Input::Text("id3"), Input::Text("2")],
    )
    .1
    .unwrap();
    assert_eq!(
        (r.draft_deg, r.corners.as_str(), r.flags),
        (5.0, "Sharp", sc::SURFACE_SOLID)
    );
    // OffsetSrf: Distance 1, Solid Yes, DeleteInput Yes.
    let r = run(CommandId::OffsetSrf, &[Input::Text("id2")]).1.unwrap();
    assert_eq!(
        (r.distance, r.flags),
        (1.0, sc::SURFACE_SOLID | sc::SURFACE_DELETE_INPUT)
    );
    // Sweep1: rail then sections.
    let r = run(
        CommandId::Sweep1,
        &[Input::Text("id4"), Input::Text("id5"), Input::Enter],
    )
    .1
    .unwrap();
    assert_eq!(
        (r.names, r.sections),
        (vec!["id4".to_string()], vec!["id5".to_string()])
    );
}

#[test]
fn edgesrf_refuses_one_curve() {
    let (_, r, msg) = run(CommandId::EdgeSrf, &[Input::Text("id6"), Input::Enter]);
    assert!(r.is_none());
    assert_eq!(msg, "EdgeSrf: select 2, 3, or 4 curves");
}
