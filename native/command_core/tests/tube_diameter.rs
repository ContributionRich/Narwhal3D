//! Tube's Diameter option: both wall steps take a diameter ("pick the radius/diameter for
//! the second tube wall"), and Radius switches back.
use narwhal_command_core::engine::{CommandId, Input, Payload, Session, Transition};
use narwhal_command_core::primitives::Shape;
use narwhal_command_core::protocol::Context;

fn run(lines: &[&str]) -> (Shape, Vec<String>) {
    let ctx = Context::default();
    let (mut s, mut last) = Session::new(CommandId::Tube, 0, &ctx);
    let mut prompts = vec![last.prompt.clone()];
    for (i, l) in lines.iter().enumerate() {
        let (n, r) = s.feed(i as u64 + 1, 0, Input::Text(l), &ctx).unwrap();
        s = n;
        last = r;
        prompts.push(last.prompt.clone());
    }
    assert_eq!(last.transition, Transition::Effect, "{}", last.message);
    let Payload::CreatePrimitive(r) = &last.effect.as_ref().unwrap().payload else {
        panic!("not a primitive");
    };
    (r.shape.clone(), prompts)
}

#[test]
fn diameter_halves_both_walls() {
    let (shape, prompts) = run(&["0,0,0", "Diameter", "4", "2", "5"]);
    assert_eq!(
        shape,
        Shape::Tube {
            outer: 2.0,
            inner: 1.0,
            height: 5.0
        }
    );
    assert!(prompts[2].starts_with("Diameter"), "{}", prompts[2]);
    assert!(prompts[3].starts_with("Diameter"), "{}", prompts[3]);
    // While diameters are typed the option reads Radius.
    assert!(prompts[2].contains("Radius"), "{}", prompts[2]);
}

#[test]
fn radius_switches_back() {
    let (shape, _) = run(&["0,0,0", "Diameter", "Radius", "4", "2", "5"]);
    assert_eq!(
        shape,
        Shape::Tube {
            outer: 4.0,
            inner: 2.0,
            height: 5.0
        }
    );
}
