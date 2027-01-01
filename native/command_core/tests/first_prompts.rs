//! First prompts that match the measured reference wording and option lists, and the
//! reference options that are not built yet, refused by name without leaving the prompt.
use narwhal_command_core::engine::{CommandId, Input, Session, Transition};
use narwhal_command_core::protocol::Context;

fn first(id: CommandId) -> (Session, String) {
    let (s, r) = Session::new(id, 0, &Context::default());
    (s, r.prompt)
}

#[test]
fn offset_asks_for_the_curve_to_offset() {
    let (_, p) = first(CommandId::Offset);
    assert!(p.starts_with("Select curve to offset ( Distance=1 "), "{p}");
}

#[test]
fn join_names_what_can_be_joined() {
    let (_, p) = first(CommandId::Join);
    assert!(
        p.starts_with(
            "Select object for join. Curves, surfaces, polysurfaces, and SubDs must be open"
        ),
        "{p}"
    );
}

#[test]
fn sweep_rail_prompts_list_chain_edges_and_it_collects_edges() {
    for (id, prompt) in [
        (CommandId::Sweep1, "Select rail ( ChainEdges ):"),
        (CommandId::Sweep2, "Select first rail ("),
    ] {
        let (s, p) = first(id);
        assert!(p.starts_with(prompt) && p.contains("ChainEdges"), "{p}");
        let (_, r) = s
            .feed(1, 0, Input::Text("ChainEdges"), &Context::default())
            .unwrap();
        assert_eq!(r.transition, Transition::Prompt);
        assert!(
            r.prompt
                .starts_with("Select edges for the rail. Press Enter when done ("),
            "{}",
            r.prompt
        );
        assert!(
            r.prompt.contains("ChainContinuity=Tangency") && r.prompt.contains("Direction=Both"),
            "{}",
            r.prompt
        );
    }
}
