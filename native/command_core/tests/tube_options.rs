//! Tube's BothSides and WallThickness options (help tube.htm): BothSides draws the tube
//! both ways from the base; WallThickness sets the distance between the two walls.
use narwhal_command_core::engine::{CommandId, Input, Payload, Session, Transition};
use narwhal_command_core::primitives::Shape;
use narwhal_command_core::protocol::Context;

fn run(lines: &[&str]) -> ([f64; 3], Shape) {
    let ctx = Context::default();
    let (mut s, mut last) = Session::new(CommandId::Tube, 0, &ctx);
    for (i, l) in lines.iter().enumerate() {
        let (n, r) = s.feed(i as u64 + 1, 0, Input::Text(l), &ctx).unwrap();
        s = n;
        last = r;
    }
    assert_eq!(last.transition, Transition::Effect, "{}", last.message);
    let Payload::CreatePrimitive(r) = &last.effect.as_ref().unwrap().payload else {
        panic!("not a primitive");
    };
    (r.center, r.shape.clone())
}

#[test]
fn both_sides_doubles_the_tube_about_the_base() {
    let (base, shape) = run(&["0,0,0", "BothSides=Yes", "4", "2", "5"]);
    assert_eq!(base, [0.0, 0.0, -5.0]);
    assert_eq!(
        shape,
        Shape::Tube {
            outer: 4.0,
            inner: 2.0,
            height: 10.0
        }
    );
}

#[test]
fn default_tube_starts_at_the_base() {
    let (base, shape) = run(&["0,0,0", "4", "2", "5"]);
    assert_eq!(base, [0.0; 3]);
    assert_eq!(
        shape,
        Shape::Tube {
            outer: 4.0,
            inner: 2.0,
            height: 5.0
        }
    );
}

#[test]
fn wall_thickness_answers_the_second_wall() {
    for lines in [
        &["0,0,0", "4", "WallThickness", "0.5", "5"][..],
        &["0,0,0", "4", "WallThickness=0.5", "5"][..],
    ] {
        let (_, shape) = run(lines);
        assert_eq!(
            shape,
            Shape::Tube {
                outer: 4.0,
                inner: 3.5,
                height: 5.0
            },
            "{lines:?}"
        );
    }
}

#[test]
fn wall_thickness_not_below_the_radius() {
    let ctx = Context::default();
    let (mut s, _) = Session::new(CommandId::Tube, 0, &ctx);
    let mut last = None;
    for (i, l) in ["0,0,0", "4", "WallThickness=5"].iter().enumerate() {
        let (n, r) = s.feed(i as u64 + 1, 0, Input::Text(l), &ctx).unwrap();
        s = n;
        last = Some(r);
    }
    let r = last.unwrap();
    assert!(
        r.message.contains("WallThickness must be positive"),
        "{}",
        r.message
    );
}
