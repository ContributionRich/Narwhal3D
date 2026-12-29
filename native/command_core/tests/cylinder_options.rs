//! Cylinder's Solid and BothSides toggles: Solid=No is the open lateral face only,
//! BothSides runs the height both ways from the base (one exact cylinder, `-h..h`).
use narwhal_command_core::engine::{CommandId, Input, Payload, Session, Transition};
use narwhal_command_core::primitives::{PrimitiveRequest, Shape};
use narwhal_command_core::protocol::Context;

fn run(lines: &[&str]) -> (Session, PrimitiveRequest, String) {
    let ctx = Context::default();
    let (mut s, mut last) = Session::new(CommandId::Cylinder, 0, &ctx);
    let first = last.prompt.clone();
    for (i, l) in lines.iter().enumerate() {
        let (n, r) = s.feed(i as u64 + 1, 0, Input::Text(l), &ctx).unwrap();
        s = n;
        last = r;
    }
    assert_eq!(last.transition, Transition::Effect, "{}", last.message);
    let Payload::CreatePrimitive(r) = &last.effect.as_ref().unwrap().payload else {
        panic!("not a primitive");
    };
    (s, (**r).clone(), first)
}

#[test]
fn the_toggles_are_offered_with_their_defaults() {
    let (_, _, prompt) = run(&["0,0,0", "2", "3"]);
    // MEASURED (reference) first prompt, less DirectionConstraint (not offered yet).
    assert_eq!(
        prompt,
        "Base of cylinder ( Solid=Yes  2Point  3Point  Tangent  FitPoints ):"
    );
    // BothSides is offered at the end of the cylinder (MEASURED help).
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::Cylinder, 0, &ctx);
    let (s, _) = s.feed(1, 0, Input::Text("0,0,0"), &ctx).unwrap();
    let (_, end) = s.feed(2, 0, Input::Text("2"), &ctx).unwrap();
    assert!(end.prompt.starts_with("End of cylinder"), "{}", end.prompt);
    assert!(end.prompt.contains("BothSides=No"), "{}", end.prompt);
}

#[test]
fn the_default_is_a_solid_from_the_base_up() {
    let (_, r, _) = run(&["0,0,0", "2", "3"]);
    assert_eq!(r.center, [0.0, 0.0, 0.0]);
    assert_eq!(
        r.shape,
        Shape::Cylinder {
            radius: 2.0,
            height: 3.0,
            solid: true
        }
    );
    assert_eq!(r.points()[3], [2.0, 3.0, 0.0]);
}

#[test]
fn both_sides_spans_minus_h_to_h_about_the_base() {
    let (_, r, _) = run(&["0,0,1", "2", "BothSides", "3"]);
    assert_eq!(r.center, [0.0, 0.0, -2.0]);
    assert_eq!(
        r.shape,
        Shape::Cylinder {
            radius: 2.0,
            height: 6.0,
            solid: true
        }
    );
}

#[test]
fn solid_no_is_the_open_lateral_face() {
    let (_, r, _) = run(&["Solid=No", "0,0,0", "2", "3"]);
    assert_eq!(
        r.shape,
        Shape::Cylinder {
            radius: 2.0,
            height: 3.0,
            solid: false
        }
    );
    assert_eq!(r.points()[3], [2.0, 3.0, 1.0]);
}

#[test]
fn both_sides_preview_mirrors_the_base_below() {
    let ctx = Context::default();
    let (mut s, _) = Session::new(CommandId::Cylinder, 0, &ctx);
    for (i, l) in ["0,0,0", "2", "BothSides"].iter().enumerate() {
        s = s.feed(i as u64 + 1, 0, Input::Text(l), &ctx).unwrap().0;
    }
    let wires = s.primitive_preview([0.0, 0.0, 3.0]).unwrap();
    assert!(
        wires[0].iter().all(|p| (p[2] + 3.0).abs() < 1e-12),
        "{:?}",
        wires[0]
    );
    assert!(wires[1].iter().all(|p| (p[2] - 3.0).abs() < 1e-12));
}
