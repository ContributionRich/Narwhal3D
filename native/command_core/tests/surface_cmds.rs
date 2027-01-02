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
            return (prompts, Some(*r), last);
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
    // OffsetSrf: Distance 1, Solid Yes, DeleteInput Yes; Enter at the flip prompt offsets.
    let (p, r, _) = run(CommandId::OffsetSrf, &[Input::Text("id2"), Input::Enter]);
    assert!(
        p[1].starts_with("Select object to flip direction. Press Enter when done"),
        "{p:?}"
    );
    let r = r.unwrap();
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

/// The count is the host's check (after "only curves can be edges", which needs the
/// objects' kinds): narwhal_host `edgesrf_names_non_curves_before_the_count`.
#[test]
fn edgesrf_leaves_the_count_to_the_host() {
    let (_, r, _) = run(CommandId::EdgeSrf, &[Input::Text("id6"), Input::Enter]);
    assert!(r.is_some());
}

#[test]
fn offsetsrf_flip_prompt_matches_python() {
    // A number SETS Distance and keeps the prompt; naming the surface flips it.
    let r = run(
        CommandId::OffsetSrf,
        &[
            Input::Text("id2"),
            Input::Text("2.5"),
            Input::Text("id2"),
            Input::Enter,
        ],
    )
    .1
    .unwrap();
    assert_eq!(r.distance, -2.5);
    // FlipAll toggles; twice is no flip.
    let r = run(
        CommandId::OffsetSrf,
        &[
            Input::Text("id2"),
            Input::Text("FlipAll"),
            Input::Text("FlipAll"),
            Input::Enter,
        ],
    )
    .1
    .unwrap();
    assert_eq!(r.distance, 1.0);
    // A non-positive number is refused and Distance kept.
    let (_, r, msg) = run(
        CommandId::OffsetSrf,
        &[Input::Text("id2"), Input::Text("-3")],
    );
    assert!(r.is_none());
    assert_eq!(msg, "OffsetSrf: the distance must be positive");
    // ThroughPoint: before the surface is refused; after, the step asks for a point.
    let (_, _, msg) = run(CommandId::OffsetSrf, &[Input::Text("ThroughPoint")]);
    assert_eq!(
        msg,
        "OffsetSrf: select the surface first, then choose ThroughPoint"
    );
    let (p, r, _) = run(
        CommandId::OffsetSrf,
        &[
            Input::Text("id2"),
            Input::Text("ThroughPoint"),
            Input::Point([1.0, 2.0, 3.0]),
        ],
    );
    assert!(p[2].starts_with("Point to offset through"), "{p:?}");
    let r = r.unwrap();
    assert_eq!(
        (r.point, r.flags & sc::SURFACE_THROUGH_POINT),
        (Some([1.0, 2.0, 3.0]), sc::SURFACE_THROUGH_POINT)
    );
}

#[test]
fn offsetsrf_options_then_enter() {
    let (p, r, m) = run(
        CommandId::OffsetSrf,
        &[
            Input::Text("id2"),
            Input::Text("Solid=No"),
            Input::Text("DeleteInput=No"),
            Input::Enter,
        ],
    );
    assert!(r.is_some(), "{p:?} {m}");
}

#[test]
fn shell_edit_thickness_cancels_or_discards_creation_picks() {
    let edit = Input::Text("EditThickness");
    let (_, effect, msg) = run(CommandId::Shell, &[edit, Input::Cancel]);
    assert!(effect.is_none());
    assert_eq!(msg, "Shell cancelled");
    let face = format!("{}id7 3", sc::FACE_PICK);
    let (prompts, effect, _) = run(
        CommandId::Shell,
        &[
            Input::Text("id7"),
            Input::Text(&face),
            Input::Point([1.0; 3]),
            edit,
            Input::Text("id8"),
            Input::Text("2.5"),
        ],
    );
    assert!(prompts[5].starts_with("New shell thickness"));
    let r = effect.unwrap();
    assert!(r.flag(sc::SURFACE_EDIT_THICKNESS));
    assert_eq!(r.names, ["id8"]);
    assert_eq!(r.distance, 2.5);
    assert!(r.faces.is_empty() && r.picks.is_empty());
}

#[test]
fn shell_face_step_matches_python() {
    let pick = |owner: &str, id: u32| format!("{}{owner} {id}", sc::FACE_PICK);
    let (a, b) = (pick("id7", 3), pick("other", 2));
    let (p, r, msg) = run(CommandId::Shell, &[Input::Text("id7"), Input::Enter]);
    assert!(
        p[1].starts_with(sc::SHELL_FACES_PROMPT.trim_end_matches(':')),
        "{p:?}"
    );
    assert!(r.is_none());
    assert_eq!(msg, "Shell: pick at least one face to remove");
    let (_, _, msg) = run(CommandId::Shell, &[Input::Text("id7"), Input::Text(&b)]);
    assert_eq!(
        msg,
        "Shell: that face belongs to other, not to the solid being shelled"
    );
    let (_, _, msg) = run(
        CommandId::Shell,
        &[Input::Text("id7"), Input::Text(&a), Input::Text(&a)],
    );
    assert_eq!(msg, "Shell: face 3 is already picked");
    let (_, _, msg) = run(
        CommandId::Shell,
        &[Input::Text("id7"), Input::Text("Thickness=-2")],
    );
    assert_eq!(msg, "Shell: the shell thickness must be positive");
    let r = run(
        CommandId::Shell,
        &[
            Input::Text("id7"),
            Input::Text(&a),
            Input::Text("1,2,3"),
            Input::Enter,
        ],
    )
    .1
    .unwrap();
    assert!(r.flag(sc::SURFACE_DELETE_INPUT));
    assert_eq!(
        (r.faces, r.picks, r.distance),
        (vec![3], vec![[1.0, 2.0, 3.0]], 1.0)
    );
}

#[test]
fn srfpt_steps_and_enter_triangle_match_python() {
    let (a, b, c, d) = ([0.0; 3], [4.0, 0.0, 0.0], [4.0, 3.0, 1.0], [0.0, 3.0, 0.0]);
    // MEASURED `SrfPtCmd.steps`, then Enter at the fourth corner makes the triangle.
    let (p, r, _) = run(
        CommandId::SrfPt,
        &[
            Input::Point(a),
            Input::Point(b),
            Input::Point(c),
            Input::Enter,
        ],
    );
    assert_eq!(
        p.iter()
            .map(|s| s.split(" (").next().unwrap().to_string())
            .collect::<Vec<_>>()[..4],
        [
            "First corner of surface:",
            "Second corner of surface:",
            "Third corner of surface:",
            "Fourth corner of surface:"
        ]
    );
    let r = r.unwrap();
    assert_eq!(r.picks, vec![a, b, c]);
    assert_eq!(
        sc::applied_message(&r, "Surface 1").as_deref(),
        Some("Created Surface 1 (triangular surface)")
    );
    let r = run(
        CommandId::SrfPt,
        &[
            Input::Point(a),
            Input::Point(b),
            Input::Point(c),
            Input::Point(d),
        ],
    )
    .1
    .unwrap();
    assert_eq!(r.picks, vec![a, b, c, d]);
    assert_eq!(
        sc::applied_message(&r, "Surface 1").as_deref(),
        Some("Created Surface 1 (four-corner surface)")
    );
    // Enter before the fourth corner does not finish.
    assert!(run(
        CommandId::SrfPt,
        &[Input::Point(a), Input::Point(b), Input::Enter]
    )
    .1
    .is_none());
}

#[test]
fn dupedge_dupborder_steps_and_output_layer_match_python() {
    for id in [CommandId::DupEdge, CommandId::DupBorder] {
        let (p, r, _) = run(id, &[Input::Text("id1"), Input::Enter]);
        assert!(p[0].starts_with("Select surfaces or polysurfaces"), "{p:?}");
        assert!(p[0].contains("OutputLayer=Current"), "{p:?}");
        let r = r.unwrap();
        assert_eq!(
            (r.names.clone(), r.corners.as_str()),
            (vec!["id1".into()], "Current")
        );
        let msg = sc::applied_message(&r, "3").unwrap();
        let label = if id == CommandId::DupEdge {
            "Edge"
        } else {
            "Border"
        };
        assert_eq!(
            msg,
            format!("Duplicate {label} -- 3 curve(s) from the selection")
        );
    }
    let r = run(
        CommandId::DupEdge,
        &[
            Input::Text("OutputLayer"),
            Input::Text("Input"),
            Input::Text("id1"),
            Input::Enter,
        ],
    )
    .1
    .unwrap();
    assert_eq!(r.corners, "Input");
}

#[test]
fn moveface_and_moveedge_steps_picks_and_options_match_python() {
    let (a, b) = ([0.0, 0.0, 10.0], [0.0, 0.0, 12.0]);
    // MEASURED `MoveFaceCmd.steps`: a viewport face pick, then from / to.
    let pick = format!("{}id1 6", sc::FACE_PICK);
    let (p, r, _) = run(
        CommandId::MoveFace,
        &[
            Input::Text("id1"),
            Input::Text(&pick),
            Input::Point(a),
            Input::Point(b),
        ],
    );
    let heads: Vec<_> = p.iter().map(|s| s.split(" (").next().unwrap()).collect();
    assert_eq!(
        heads,
        [
            "Select faces",
            "Select a face",
            "Point to move from",
            "To point"
        ]
    );
    assert!(p[1].contains("DirectionConstraint=None"), "{}", p[1]);
    assert!(p[1].contains("DeleteBoundary=No"), "{}", p[1]);
    let r = r.unwrap();
    assert_eq!(
        (r.names.clone(), r.faces.clone(), r.picks.clone()),
        (vec!["id1".to_string()], vec![6], vec![a, b])
    );
    assert_eq!(r.corners, "None");
    assert_eq!(
        sc::applied_message(&r, "6 of id1 by 0,0,2").as_deref(),
        Some("Moved face 6 of id1 by 0,0,2")
    );
    // A face of another object is refused and the prompt stays.
    let other = format!("{}id9 2", sc::FACE_PICK);
    let (p, r, m) = run(
        CommandId::MoveFace,
        &[Input::Text("id1"), Input::Text(&other)],
    );
    assert!(r.is_none());
    assert_eq!(m, "MoveFace: that face belongs to id9, not to id1");
    assert!(p[2].starts_with("Select a face ("), "{p:?}");
    // A typed point on the face, and DirectionConstraint=Normal.
    let r = run(
        CommandId::MoveFace,
        &[
            Input::Text("id1"),
            Input::Text("DirectionConstraint"),
            Input::Text("Normal"),
            Input::Text("5,5,10"),
            Input::Point(a),
            Input::Point(b),
        ],
    )
    .1
    .unwrap();
    assert_eq!(r.faces, Vec::<u32>::new());
    assert_eq!(r.picks, vec![[5.0, 5.0, 10.0], a, b]);
    assert_eq!(r.corners, "Normal");
    // MoveEdge: an edge clicked at the first prompt names the solid AND the edge.
    let pick = format!("{}id3 4", sc::EDGE_PICK);
    let (p, r, _) = run(
        CommandId::MoveEdge,
        &[Input::Text(&pick), Input::Point(a), Input::Point(b)],
    );
    assert!(p[0].starts_with("Select edges ("), "{p:?}");
    assert!(p[1].starts_with("Point to move from ("), "{p:?}");
    let r = r.unwrap();
    assert_eq!(
        (r.names.clone(), r.faces.clone(), r.corners.clone()),
        (vec!["id3".to_string()], vec![4], "None".to_string())
    );
}

#[test]
fn sweep1_takes_two_to_four_freeform_sections_in_typed_order() {
    // MEASURED `Sweep1Cmd`: sections typed one per line, Enter sweeps them in that order.
    let r = run(
        CommandId::Sweep1,
        &[
            Input::Text("id1"),
            Input::Text("id3"),
            Input::Text("id2"),
            Input::Enter,
        ],
    )
    .1
    .unwrap();
    assert_eq!(r.sections, vec!["id3".to_string(), "id2".to_string()]);
    assert_eq!(r.corners, "Freeform");
    // Roadlike with two sections, and five sections, are refused by name.
    let (_, r, m) = run(
        CommandId::Sweep1,
        &[
            Input::Text("id1"),
            Input::Text("Roadlike"),
            Input::Text("id3"),
            Input::Text("id2"),
            Input::Enter,
        ],
    );
    assert!(r.is_none(), "{r:?} {m}");
    assert_eq!(
        m,
        "Sweep1: Roadlike with 2 cross-sections is not implemented yet; bounded Freeform \
         supports two to four. Nothing was created."
    );
    let mut five = vec![Input::Text("id1")];
    five.extend(["s1", "s2", "s3", "s4", "s5"].map(Input::Text));
    five.push(Input::Enter);
    let (_, r, m) = run(CommandId::Sweep1, &five);
    assert!(r.is_none());
    assert!(
        m.starts_with("Sweep1: Freeform with 5 cross-sections"),
        "{m}"
    );
}

#[test]
fn sweep2_steps_options_and_refusals_match_python() {
    // MEASURED `Sweep2Cmd.steps` / `options`.
    let (p, r, _) = run(
        CommandId::Sweep2,
        &[
            Input::Text("a"),
            Input::Text("b"),
            Input::Text("MaintainHeight"),
            Input::Text("s"),
            Input::Enter,
        ],
    );
    let heads: Vec<_> = p.iter().map(|s| s.split(" (").next().unwrap()).collect();
    assert_eq!(
        heads[..3],
        [
            "Select first rail",
            "Select second rail",
            "Select cross-section curves. Press Enter when done"
        ]
    );
    assert!(
        p[0].contains("MaintainHeight=No") && p[0].contains("RefitRails=No"),
        "{}",
        p[0]
    );
    let r = r.unwrap_or_else(|| panic!("{p:?}"));
    assert_eq!(
        (r.names.clone(), r.sections.clone()),
        (
            vec!["a".to_string(), "b".to_string()],
            vec!["s".to_string()]
        )
    );
    assert!(r.flag(sc::SURFACE_MAINTAIN_HEIGHT));
    // Two sections, and a rail given again as the only section, are refused by name.
    let (_, r, m) = run(
        CommandId::Sweep2,
        &[
            Input::Text("a"),
            Input::Text("b"),
            Input::Text("s"),
            Input::Text("t"),
            Input::Enter,
        ],
    );
    assert!(r.is_none());
    assert_eq!(m, "Sweep2: sweeping through 2 cross-sections is not implemented yet -- one cross-section is. Nothing was created.");
    let (_, r, m) = run(
        CommandId::Sweep2,
        &[Input::Text("a"), Input::Text("b"), Input::Text("a")],
    );
    // A rail is never also a cross-section: the pick is refused at the prompt
    // (owner bug 2026-12-30) and nothing is created.
    assert!(r.is_none());
    assert!(
        m.contains("a was already selected for an earlier prompt"),
        "{m}"
    );
}

#[test]
fn sweep2_refit_rails_token_is_accepted_and_wired_as_a_flag() {
    // Sweep2-RefitRails acceptance test 1: the `RefitRails` token is accepted by the
    // parser and carried to the host as a flag; the default is off.
    let (_, r, m) = run(
        CommandId::Sweep2,
        &[
            Input::Text("a"),
            Input::Text("b"),
            Input::Text("RefitRails"),
            Input::Text("s"),
            Input::Enter,
        ],
    );
    let r = r.unwrap_or_else(|| panic!("{m}"));
    assert!(r.flag(sc::SURFACE_REFIT_RAILS));
    assert!(!r.flag(sc::SURFACE_MAINTAIN_HEIGHT));
    // Without the token the flag stays off (acceptance test 2's command half).
    let (_, r, m) = run(
        CommandId::Sweep2,
        &[
            Input::Text("a"),
            Input::Text("b"),
            Input::Text("s"),
            Input::Enter,
        ],
    );
    let r = r.unwrap_or_else(|| panic!("{m}"));
    assert!(!r.flag(sc::SURFACE_REFIT_RAILS));
}

/// #1216, #1375, #1218 (OURS defaults): ExtrudeSrfToPoint, ExtrudeSrfAlongCrv and Slab
/// collect their inputs; unported modes refuse by name and never act.
#[test]
fn extrudesrftopoint_alongcrv_and_slab_collect_their_inputs() {
    let (p, r, _) = run(
        CommandId::ExtrudeSrfToPoint,
        &[Input::Text("s1"), Input::Point([1.0, 2.0, 5.0])],
    );
    assert!(p[0].starts_with("Select surface to extrude"), "{p:?}");
    assert!(p[1].starts_with("Point to extrude to"), "{p:?}");
    let r = r.unwrap();
    assert_eq!(
        (r.names.clone(), r.point, r.flags),
        (
            vec!["s1".to_string()],
            Some([1.0, 2.0, 5.0]),
            sc::SURFACE_SOLID
        )
    );
    assert_eq!(
        r.kind(),
        narwhal_command_core::engine::EffectKind::ExtrudeSrfToPoint
    );
    // The surface then the path, both in `names`; DeleteInput=Yes sets its bit.
    let (p, r, _) = run(
        CommandId::ExtrudeSrfAlongCrv,
        &[
            Input::Text("DeleteInput=Yes"),
            Input::Text("s1"),
            Input::Text("c1"),
        ],
    );
    assert!(
        p.iter()
            .any(|p| p.starts_with("Select path curve near its start")),
        "{p:?}"
    );
    let r = r.unwrap();
    assert_eq!(
        (r.names, r.flags),
        (
            vec!["s1".to_string(), "c1".to_string()],
            sc::SURFACE_SOLID | sc::SURFACE_DELETE_INPUT
        )
    );
    // Slab: side point, then the height; Distance (default 1) is the width.
    let (p, r, _) = run(
        CommandId::Slab,
        &[
            Input::Text("Distance=2"),
            Input::Text("c1"),
            Input::Point([0.0, 1.0, 0.0]),
            Input::Text("3"),
        ],
    );
    assert!(p.iter().any(|p| p.starts_with("Side to offset")), "{p:?}");
    let r = r.unwrap();
    assert_eq!(
        (r.distance, r.draft_deg, r.point, r.flags),
        (3.0, 2.0, Some([0.0, 1.0, 0.0]), 0)
    );
    let r = run(
        CommandId::Slab,
        &[
            Input::Text("c1"),
            Input::Point([0.0, 1.0, 0.0]),
            Input::Text("3"),
        ],
    )
    .1
    .unwrap();
    assert_eq!(r.draft_deg, 1.0);
    // Unported modes say so.
    for (id, mode) in [
        (CommandId::ExtrudeSrfToPoint, "ToBoundary"),
        (CommandId::ExtrudeCrvToPoint, "SplitAtTangents"),
        (CommandId::ExtrudeCrvTapered, "SplitAtTangents"),
        (CommandId::ExtrudeSrfAlongCrv, "SubCurve"),
        (CommandId::Slab, "Loose"),
    ] {
        let (_, r, msg) = run(id, &[Input::Text(mode)]);
        assert!(r.is_none());
        assert!(msg.contains("not implemented yet"), "{id:?} {mode}: {msg}");
    }
}

/// #1413, #1414 (OURS V1 defaults): BlendSrf and MatchSrf take two edge picks (the host's
/// viewport pick or `<object> <edge>` typed), carry the continuity words and bulges, and
/// refuse unported options by name.
#[test]
fn blendsrf_and_matchsrf_collect_two_edges() {
    let pick = format!("{}s1 3", sc::EDGE_PICK);
    let (p, r, _) = run(
        CommandId::BlendSrf,
        &[Input::Text(&pick), Input::Text("s2 1")],
    );
    assert!(p[0].starts_with("Select first edge"), "{p:?}");
    assert!(p[1].starts_with("Select second edge"), "{p:?}");
    let r = r.unwrap();
    assert_eq!(
        (r.names.clone(), r.faces.clone(), r.corners.as_str()),
        (
            vec!["s1".to_string(), "s2".to_string()],
            vec![3, 1],
            "Tangency Tangency"
        )
    );
    assert_eq!((r.draft_deg, r.distance), (1.0, 1.0));
    assert_eq!(r.kind(), narwhal_command_core::engine::EffectKind::BlendSrf);
    let (_, r, _) = run(
        CommandId::BlendSrf,
        &[
            Input::Text("Continuity1=Curvature"),
            Input::Text("Continuity2=Position"),
            Input::Text("Bulge2=0.5"),
            Input::Text("s1:3"),
            Input::Text("s1:1"),
        ],
    );
    let r = r.unwrap();
    assert_eq!(
        (r.corners.as_str(), r.distance),
        ("Curvature Position", 0.5)
    );
    // The same edge twice and a non-edge are refused.
    let (_, r, m) = run(
        CommandId::BlendSrf,
        &[Input::Text("s1 3"), Input::Text("s1 3")],
    );
    assert!(r.is_none() && m.contains("two different edges"), "{m}");
    let (_, r, m) = run(
        CommandId::MatchSrf,
        &[Input::Text("s1"), Input::Text("s2 1")],
    );
    assert!(r.is_none() && m.contains("pick a surface edge"), "{m}");
    let (p, r, _) = run(
        CommandId::MatchSrf,
        &[
            Input::Text("PreserveOtherEnd=Tangency"),
            Input::Text("s1 2"),
            Input::Text("s2 4"),
        ],
    );
    assert!(p
        .iter()
        .any(|p| p.starts_with("Select untrimmed surface edge to change")));
    let r = r.unwrap();
    assert_eq!(
        (
            r.names.clone(),
            r.faces.clone(),
            r.corners.as_str(),
            r.kind()
        ),
        (
            vec!["s1".to_string(), "s2".to_string()],
            vec![2, 4],
            "Tangency Tangency",
            narwhal_command_core::engine::EffectKind::MatchSrf
        )
    );
    for (id, mode) in [
        (CommandId::BlendSrf, "ChainEdges"),
        (CommandId::BlendSrf, "Straighten"),
        (CommandId::MatchSrf, "MultipleMatches"),
        (CommandId::MatchSrf, "AverageSurfaces"),
    ] {
        let (_, r, msg) = run(id, &[Input::Text(mode)]);
        assert!(r.is_none());
        assert!(msg.contains("not implemented yet"), "{id:?} {mode}: {msg}");
    }
}

/// #1382 (OURS defaults KeepAll=Yes, DeleteInput=Yes): WireCut takes one curve, the solids and
/// a depth (typed, picked, or Enter to cut through); KeepAll=No asks for the part to cut away.
#[test]
fn wirecut_collects_the_curve_the_solids_and_the_depth() {
    let start = [
        Input::Text("c1"),
        Input::Text("s1"),
        Input::Text("s2"),
        Input::Enter,
    ];
    let with = |more: &[Input<'static>]| {
        let mut all = start.to_vec();
        all.extend_from_slice(more);
        run(CommandId::WireCut, &all)
    };
    let (p, r, _) = with(&[Input::Enter]);
    assert!(p[0].starts_with("Select cutting curve"), "{p:?}");
    assert!(p[1].starts_with("Select solids to cut"), "{p:?}");
    assert!(p[4].starts_with("Cut depth"), "{p:?}");
    let r = r.unwrap();
    assert_eq!(r.kind(), narwhal_command_core::engine::EffectKind::WireCut);
    assert_eq!(r.sections, ["c1"]);
    assert_eq!(r.names, ["s1", "s2"]);
    assert_eq!(
        r.flags,
        sc::SURFACE_CUT_THROUGH | sc::SURFACE_KEEP_ALL | sc::SURFACE_DELETE_INPUT
    );
    // A typed and a picked depth are not a cut through.
    let r = with(&[Input::Text("DeleteInput=No"), Input::Text("-3")])
        .1
        .unwrap();
    assert_eq!(
        (r.distance, r.point, r.flags),
        (-3.0, None, sc::SURFACE_KEEP_ALL)
    );
    let r = with(&[Input::Point([1.0, 2.0, 3.0])]).1.unwrap();
    assert_eq!(
        (r.distance, r.point, r.flag(sc::SURFACE_CUT_THROUGH)),
        (0.0, Some([1.0, 2.0, 3.0]), false)
    );
    let (_, r, m) = with(&[Input::Text("0")]);
    assert!(r.is_none() && m.contains("nonzero"), "{m}");
    // KeepAll=No cuts one part away from one solid.
    let (_, r, m) = with(&[
        Input::Text("KeepAll=No"),
        Input::Enter,
        Input::Point([0.0; 3]),
    ]);
    assert!(r.is_none() && m.contains("not implemented yet"), "{m}");
    let one = [Input::Text("c1"), Input::Text("s1"), Input::Enter];
    let one = |more: &[Input<'static>]| {
        let mut all = one.to_vec();
        all.extend_from_slice(more);
        run(CommandId::WireCut, &all)
    };
    let (p, r, _) = one(&[
        Input::Text("KeepAll=No"),
        Input::Enter,
        Input::Enter,
        Input::Point([4.0, 5.0, 6.0]),
    ]);
    assert!(p.last().unwrap().starts_with(sc::CUT_AWAY_PROMPT), "{p:?}");
    let r = r.unwrap();
    assert!(!r.flag(sc::SURFACE_KEEP_ALL) && r.flag(sc::SURFACE_CUT_THROUGH));
    assert_eq!(r.picks, [[4.0, 5.0, 6.0]]);
    // KeepAll turned back on at the pick needs no pick.
    let r = one(&[
        Input::Text("KeepAll=No"),
        Input::Text("2"),
        Input::Text("KeepAll=Yes"),
    ])
    .1
    .unwrap();
    assert!(r.flag(sc::SURFACE_KEEP_ALL) && r.picks.is_empty());
    assert_eq!(r.distance, 2.0);
}

/// ExtrudeSrf's distance step is ExtrudeCrv's: the host's surface frame, a picked point
/// measured along the axis from the surface (the pointer side sets the sign), a typed
/// positive distance taking the hovered side, Enter repeating the remembered distance,
/// Direction and SetBasePoint working, and ToBoundary asking for its boundary.
#[test]
fn extrudesrf_distance_is_picked_or_typed_with_direction_and_base_point() {
    let ctx = Context::default();
    let request = std::cell::Cell::new(0u64);
    let feed = |s: Session, inputs: &[Input]| {
        let mut s = s;
        let mut last = None;
        for input in inputs {
            request.set(request.get() + 1);
            let (next, reply) = s.feed(request.get(), 1, *input, &ctx).unwrap();
            s = next;
            last = Some(reply);
        }
        (s, last.unwrap())
    };
    let surface = |r: narwhal_command_core::engine::Reply| match r.effect.map(|e| e.payload) {
        Some(Payload::Surface(r)) => *r,
        other => panic!(
            "a surface effect, got {other:?} {:?} {:?}",
            r.transition, r.message
        ),
    };
    let frame = Input::CurvePoint([0.0, 0.0, 1.0], [0.0, 0.0, 1.0]);
    // A click below the surface plane: the distance is negative.
    let (s, _) = Session::new(CommandId::ExtrudeSrf, 1, &ctx);
    let (s, reply) = feed(s, &[Input::Text("id2"), frame]);
    assert!(
        reply.prompt.starts_with("Extrusion distance"),
        "{}",
        reply.prompt
    );
    // The ghost follows the cursor along the axis.
    assert_eq!(
        s.transform_preview([5.0, 0.0, 3.0]).unwrap().map(|m| m[3]),
        Some([0.0, 0.0, 2.0])
    );
    let (_, reply) = feed(s, &[Input::Point([1.0, 1.0, -2.0])]);
    let r = surface(reply);
    assert_eq!((r.distance, r.flags, r.point), (-3.0, 0, None));
    // A typed positive distance takes the side the pointer is on.
    let (s, _) = Session::new(CommandId::ExtrudeSrf, 1, &ctx);
    let (_, reply) = feed(
        s,
        &[
            Input::Text("id2"),
            frame,
            Input::TextWithCursor("2", [0.0, 0.0, -5.0]),
        ],
    );
    assert_eq!(surface(reply).distance, -2.0);
    // Enter repeats the remembered distance.
    let (s, _) = Session::new_with_extrude_distance(CommandId::ExtrudeSrf, 1, &ctx, 4.0);
    let (s, reply) = feed(s, &[Input::Text("id2")]);
    assert!(
        reply.prompt.starts_with("Extrusion distance <4>"),
        "{}",
        reply.prompt
    );
    let (_, reply) = feed(s, &[Input::Enter]);
    assert_eq!(surface(reply).distance, 4.0);
    // Direction: the picked axis travels with the request.
    let (s, _) = Session::new(CommandId::ExtrudeSrf, 1, &ctx);
    let (_, reply) = feed(
        s,
        &[
            Input::Text("id2"),
            frame,
            Input::Text("Direction"),
            Input::Point([0.0, 0.0, 0.0]),
            Input::Point([2.0, 0.0, 0.0]),
            Input::Point([3.0, 7.0, 1.0]),
        ],
    );
    let r = surface(reply);
    assert_eq!(
        (r.distance, r.flags, r.point),
        (3.0, sc::SURFACE_DIRECTION, Some([1.0, 0.0, 0.0]))
    );
    // SetBasePoint: the picked distance is measured from the base point.
    let (s, _) = Session::new(CommandId::ExtrudeSrf, 1, &ctx);
    let (_, reply) = feed(
        s,
        &[
            Input::Text("id2"),
            frame,
            Input::Text("SetBasePoint"),
            Input::Point([0.0, 0.0, 5.0]),
            Input::Point([0.0, 0.0, 6.5]),
        ],
    );
    assert_eq!(surface(reply).distance, 1.5);
    // ToBoundary needs the surface first; then the last step asks for the boundary (#51).
    let (s, _) = Session::new(CommandId::ExtrudeSrf, 1, &ctx);
    let (s, reply) = feed(s, &[Input::Text("_ToBoundary=_Yes")]);
    assert_eq!(reply.message, "ExtrudeSrf: choose the surface first");
    let (_, reply) = feed(s, &[Input::Text("id2"), frame, Input::Text("ToBoundary")]);
    assert_eq!(reply.message, "ExtrudeSrf: select a boundary surface");
    assert!(
        reply.prompt.starts_with("Select boundary surface"),
        "{}",
        reply.prompt
    );
}

/// #51 ExtrudeSrf ToBoundary: the boundary object replaces the distance. It goes in the
/// request with its flag and distance 0, keeps a picked Direction, is taken back by `=No`,
/// leaves the remembered distance alone and refuses BothSides and the surface itself.
#[test]
fn extrudesrf_to_boundary_asks_for_the_boundary_instead_of_a_distance() {
    use narwhal_command_core::engine::{Outcome, Reply, Transition};
    use narwhal_command_core::surface_cmds as sc;
    let ctx = Context::default();
    let frame = Input::CurvePoint([0.0, 0.0, 1.0], [0.0, 0.0, 1.0]);
    let run = |lines: &[&str]| -> (Session, Reply, u64) {
        let (mut s, _) = Session::new_with_extrude_distance(CommandId::ExtrudeSrf, 1, &ctx, 4.0);
        let inputs = [Input::Text("id2"), frame].into_iter();
        let (mut n, mut last) = (0, None);
        for input in inputs.chain(lines.iter().map(|l| Input::Text(l))) {
            n += 1;
            let (next, reply) = s.feed(n, 1, input, &ctx).unwrap();
            (s, last) = (next, Some(reply));
        }
        (s, last.unwrap(), n)
    };
    let request = |r: &Reply| match r.effect.as_ref().map(|e| &e.payload) {
        Some(Payload::Surface(r)) => (**r).clone(),
        other => panic!("{other:?} {}", r.message),
    };
    for on in ["ToBoundary", "_ToBoundary=_Yes"] {
        let (s, reply, n) = run(&["Solid=Yes", "DeleteInput=Yes", on, "id7"]);
        let r = request(&reply);
        assert_eq!((r.names.len(), r.names[0].as_str()), (1, "id2"));
        assert_eq!(r.boundary.as_deref(), Some("id7"));
        assert_eq!((r.distance, r.point), (0.0, None));
        let want = sc::SURFACE_TO_BOUNDARY | sc::SURFACE_SOLID | sc::SURFACE_DELETE_INPUT;
        assert_eq!(r.flags, want);
        // Done: the message names the option, the remembered distance stays.
        let id = reply.effect.unwrap().id;
        let applied = Outcome::Applied {
            revision: 2,
            text: "Solid3",
        };
        let (s, reply) = s.resolve(n, id, applied).unwrap();
        assert_eq!(reply.transition, Transition::Done);
        assert_eq!(reply.message, "Created Solid3 (ToBoundary)");
        assert_eq!(s.remembered_extrude_distance(), None);
    }
    // A picked Direction goes along, chosen before or after ToBoundary.
    for lines in [
        ["Direction", "0,0,0", "0,3,4", "ToBoundary", "id7"],
        ["ToBoundary", "Direction", "0,0,0", "0,3,4", "id7"],
    ] {
        let r = request(&run(&lines).1);
        assert_eq!(r.boundary.as_deref(), Some("id7"), "{lines:?}");
        assert_eq!(r.point, Some([0.0, 0.6, 0.8]), "{lines:?}");
        assert!(r.flag(sc::SURFACE_DIRECTION) && r.flag(sc::SURFACE_TO_BOUNDARY));
    }
    // =No asks for the distance again.
    let (_, reply, _) = run(&["ToBoundary", "ToBoundary=No"]);
    assert!(
        reply.prompt.starts_with("Extrusion distance <4>"),
        "{}",
        reply.prompt
    );
    let r = request(&run(&["ToBoundary", "ToBoundary=No", "3"]).1);
    assert_eq!((r.distance, r.boundary.as_deref()), (3.0, None));
    assert!(!r.flag(sc::SURFACE_TO_BOUNDARY));
    // Refused by name, no effect.
    let (_, reply, _) = run(&["BothSides=Yes", "ToBoundary", "id7"]);
    assert!(reply.effect.is_none());
    assert_eq!(reply.transition, Transition::Cancelled);
    assert_eq!(
        reply.message,
        "ExtrudeSrf: ToBoundary cannot be combined with BothSides"
    );
    // The surface itself cannot be the boundary: the step asks again.
    let (_, reply, _) = run(&["ToBoundary", "id2"]);
    assert!(reply.effect.is_none());
    assert_eq!(
        reply.message,
        "id2 was already selected for an earlier prompt"
    );
    let (_, reply, _) = run(&["ToBoundary", "SetBasePoint"]);
    assert_eq!(
        reply.message,
        "ExtrudeSrf: SetBasePoint does not apply in ToBoundary mode"
    );
}

/// #55: Point takes one cross-section and then the point; the request carries the point.
#[test]
fn sweeps_end_in_a_point() {
    for (id, rails) in [
        (CommandId::Sweep1, &["a"][..]),
        (CommandId::Sweep2, &["a", "b"][..]),
    ] {
        let name = if rails.len() == 1 { "Sweep1" } else { "Sweep2" };
        let mut inputs: Vec<Input> = rails.iter().map(|r| Input::Text(r)).collect();
        // Before there is a cross-section it is refused by name.
        let (_, r, m) = run(id, &[Input::Text("Point")]);
        assert!(r.is_none());
        assert_eq!(
            m,
            format!("{name}: select the cross-sections before choosing Point")
        );
        inputs.extend([Input::Text("s"), Input::Text("Point")]);
        let (p, r, _) = run(id, &inputs);
        assert!(r.is_none());
        assert!(
            p.last().unwrap().starts_with("End point of the sweep"),
            "{p:?}"
        );
        inputs.push(Input::Point([1.0, 2.0, 3.0]));
        let r = run(id, &inputs).1.unwrap();
        assert_eq!(
            (r.point, r.sections, r.names.len()),
            (Some([1.0, 2.0, 3.0]), vec!["s".to_string()], rails.len())
        );
        // Without Point the sweep starts at once, as it did.
        inputs.truncate(rails.len() + 1);
        inputs.push(Input::Enter);
        assert_eq!(run(id, &inputs).1.unwrap().point, None);
    }
}

/// #55: ClosedSweep is taken once there are two cross-sections, up to 32 of them.
#[test]
fn sweep1_closed_sweep_needs_two_sections() {
    let names: Vec<String> = (1..=33).map(|k| format!("s{k}")).collect();
    let sweep = |n: usize, then: &[&'static str]| {
        let mut inputs = vec![Input::Text("a")];
        inputs.extend(names[..n].iter().map(|s| Input::Text(s)));
        inputs.extend(then.iter().map(|t| Input::Text(t)));
        inputs.push(Input::Enter);
        let (_, r, m) = run(CommandId::Sweep1, &inputs);
        (r, m)
    };
    for n in [2, 5, 32] {
        let r = sweep(n, &["ClosedSweep"]).0.unwrap();
        assert!(r.flag(sc::SURFACE_CLOSED_SWEEP));
        assert_eq!(r.sections, names[..n]);
    }
    let (r, m) = sweep(33, &["ClosedSweep"]);
    assert!(r.is_none() && m.contains("at most 32"), "{m}");
    // Once more turns it off; with one section it is not taken, and the sweep is a plain one.
    let r = sweep(2, &["ClosedSweep", "ClosedSweep"]).0.unwrap();
    assert!(!r.flag(sc::SURFACE_CLOSED_SWEEP));
    let r = sweep(1, &["ClosedSweep"]).0.unwrap();
    assert!(!r.flag(sc::SURFACE_CLOSED_SWEEP));
    // Roadlike has no closed sweep.
    let (r, m) = sweep(2, &["ClosedSweep", "Roadlike"]);
    assert!(r.is_none() && m.contains("Roadlike"), "{m}");
}

/// #55: ChainEdges makes one rail of the edges picked until Enter.
#[test]
fn sweeps_take_a_chain_of_edges_for_a_rail() {
    let edges = [
        Input::Text("ChainEdges"),
        Input::Text("o#edge3"),
        Input::Text("o#edge1"),
        Input::Enter,
    ];
    let mut one = edges.to_vec();
    one.extend([Input::Text("s"), Input::Enter]);
    let r = run(CommandId::Sweep1, &one).1.unwrap();
    assert_eq!(r.names, ["o#edge3|o#edge1"]);
    assert_eq!(r.sections, ["s"]);
    // Sweep2, as the first and as the second rail.
    let mut first = edges.to_vec();
    first.extend([Input::Text("b"), Input::Text("s"), Input::Enter]);
    let r = run(CommandId::Sweep2, &first).1.unwrap();
    assert_eq!(r.names, ["o#edge3|o#edge1", "b"]);
    let mut second = vec![Input::Text("b")];
    second.extend(edges);
    second.extend([Input::Text("s"), Input::Enter]);
    let r = run(CommandId::Sweep2, &second).1.unwrap();
    assert_eq!(r.names, ["b", "o#edge3|o#edge1"]);
    // An edge of the rail is no cross-section, and a whole object is no edge.
    let mut again = edges.to_vec();
    again.push(Input::Text("o#edge1"));
    let (_, r, m) = run(CommandId::Sweep1, &again);
    assert!(
        r.is_none() && m.contains("already selected for an earlier prompt"),
        "{m}"
    );
    for (pick, why) in [
        (Some("o"), "the edges of one surface or solid"),
        (None, "pick the surface edges of the rail"),
    ] {
        let mut inputs = vec![Input::Text("ChainEdges")];
        inputs.extend(pick.map(Input::Text));
        inputs.push(Input::Enter);
        let (_, r, m) = run(CommandId::Sweep1, &inputs);
        assert!(r.is_none() && m.contains(why), "{m}");
    }
    let (_, _, m) = run(
        CommandId::Sweep1,
        &[Input::Text("a"), Input::Text("ChainEdges")],
    );
    assert_eq!(
        m,
        "Sweep1: ChainEdges picks a rail; the rail is already chosen"
    );
}

/// OrientOnSrf up to its target step: objects, base (0,0,0), reference (2,0,0), surface.
fn orient(
    options: &[&'static str],
    tail: &[Input<'static>],
) -> (Vec<String>, Option<SurfaceRequest>, String) {
    let mut inputs: Vec<Input> = vec![Input::Text("o1"), Input::Enter];
    inputs.extend(options.iter().map(|o| Input::Text(o)));
    inputs.extend([
        Input::Point([0.0, 0.0, 0.0]),
        Input::Point([2.0, 0.0, 0.0]),
        Input::Text("s1"),
        Input::Enter,
    ]);
    inputs.extend_from_slice(tail);
    run(CommandId::OrientOnSrf, &inputs)
}

/// Copy=Yes (the default) keeps asking for target points until Enter: three picks give
/// three targets in ONE request (one Undo record on the host), each unscaled, unturned.
#[test]
fn orient_on_srf_takes_target_points_until_enter() {
    let t = [[1.0, 0.0, 5.0], [0.0, 1.0, 5.0], [0.0, 0.0, 5.0]];
    let (p, r, _) = orient(
        &[],
        &[
            Input::Point(t[0]),
            Input::Point(t[1]),
            Input::Point(t[2]),
            Input::Enter,
        ],
    );
    let r = r.expect("Enter places the copies");
    assert!(p.last().unwrap().contains("Press Enter when done"), "{p:?}");
    let mut want = vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    for q in t {
        want.extend([q, [1.0; 3], [0.0; 3]]);
    }
    assert_eq!(r.picks, want);
    assert!(r.flag(sc::SURFACE_COPY));
    // Copy=No places once, at the first target.
    let (_, r, _) = orient(&["Copy=No"], &[Input::Point(t[0])]);
    let r = r.expect("Copy=No runs on the first target");
    assert_eq!(r.picks.len(), 2 + sc::ORIENT_ROWS);
    assert!(!r.flag(sc::SURFACE_COPY));
    // Enter before any target places nothing.
    let (_, r, m) = orient(&[], &[Input::Enter]);
    assert!(r.is_none() && m.contains("cancelled"), "{m}");
}

/// Scale and Rotation: fixed values ride on every target; Prompt asks per copy (a typed
/// factor, or a point whose distance from the target over the reference distance is it).
#[test]
fn orient_on_srf_scale_and_rotation_options() {
    let t = [3.0, 0.0, 5.0];
    let rows = |r: SurfaceRequest| (r.picks[3], r.picks[4]);
    let one = |opts: &[&'static str], tail: &[Input<'static>]| {
        let (p, r, m) = orient(opts, tail);
        (p, rows(r.unwrap_or_else(|| panic!("no request: {m}"))))
    };
    let (_, got) = one(
        &["Rotation=Angle", "Angle=90", "Copy=No"],
        &[Input::Point(t)],
    );
    assert_eq!(got, ([1.0; 3], [90.0, 0.0, 0.0]));
    let (_, got) = one(
        &["Scale=Uniform", "ScaleFactor=2", "Copy=No"],
        &[Input::Point(t)],
    );
    assert_eq!(got, ([2.0; 3], [0.0; 3]));
    let (_, got) = one(
        &["Scale=XYZ", "XScale=2", "YScale=3", "ZScale=4", "Copy=No"],
        &[Input::Point(t)],
    );
    assert_eq!(got, ([2.0, 3.0, 4.0], [0.0; 3]));
    let (p, got) = one(
        &["Scale=Prompt", "Rotation=Prompt", "Copy=No"],
        &[Input::Point(t), Input::Text("3"), Input::Text("45")],
    );
    assert!(p.iter().any(|s| s.starts_with("Scale factor")), "{p:?}");
    assert!(p.iter().any(|s| s.starts_with("Rotation angle")), "{p:?}");
    assert_eq!(got, ([3.0; 3], [45.0, 0.0, 0.0]));
    // A picked scale point 4 from the target over the reference distance 2: factor 2.
    let (_, got) = one(
        &["Scale=Prompt", "Copy=No"],
        &[Input::Point(t), Input::Point([3.0, 4.0, 5.0])],
    );
    assert_eq!(got, ([2.0; 3], [0.0; 3]));
}

/// The help's other OrientOnSrf options answer by name as not implemented yet.
#[test]
fn orient_on_srf_unported_options_say_so() {
    for name in ["OnSurface", "Rigid", "ConstrainNormal", "IP"] {
        let (_, r, m) = orient(&[], &[Input::Text(name)]);
        assert!(r.is_none(), "{name}");
        assert!(
            m.contains(name) && m.contains("not implemented yet"),
            "{name}: {m:?}"
        );
    }
}
