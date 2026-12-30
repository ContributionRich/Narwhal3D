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
fn sweep1_rail_prompt_lists_chain_edges_and_refuses_it_by_name() {
    let (s, p) = first(CommandId::Sweep1);
    assert_eq!(p, "Select rail ( ChainEdges ):");
    let (_, r) = s
        .feed(1, 0, Input::Text("ChainEdges"), &Context::default())
        .unwrap();
    assert_eq!(r.transition, Transition::Prompt);
    assert_eq!(r.message, "Sweep1: ChainEdges is not implemented yet");
    assert_eq!(r.prompt, p);
}
