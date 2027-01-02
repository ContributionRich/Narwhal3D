//! Ellipsoid construction modes kept from the first implementation: Corner and Vertical
//! each end in ONE exact `Shape::Ellipsoid` (the rest: tests/ellipsoid_options.rs).
use narwhal_command_core::engine::{CommandId, Input, Payload, Session, Transition};
use narwhal_command_core::primitives::{PrimitiveRequest, Shape};
use narwhal_command_core::protocol::Context;

fn run(lines: &[&str]) -> PrimitiveRequest {
    let ctx = Context::default();
    let (mut s, mut last) = Session::new(CommandId::Ellipsoid, 0, &ctx);
    for (i, l) in lines.iter().enumerate() {
        let (n, r) = s.feed(i as u64 + 1, 0, Input::Text(l), &ctx).unwrap();
        s = n;
        last = r;
    }
    assert_eq!(last.transition, Transition::Effect, "{}", last.message);
    let Payload::CreatePrimitive(r) = &last.effect.as_ref().unwrap().payload else {
        panic!("not a primitive");
    };
    (**r).clone()
}

fn axes(r: &PrimitiveRequest) -> [f64; 3] {
    let Shape::Ellipsoid { a, b, c } = r.shape else {
        panic!("not an ellipsoid: {:?}", r.shape);
    };
    [a, b, c]
}

fn close(a: [f64; 3], b: [f64; 3]) {
    for i in 0..3 {
        assert!((a[i] - b[i]).abs() < 1e-12, "{a:?} != {b:?}");
    }
}

#[test]
fn corner_spans_the_enclosing_rectangle() {
    let r = run(&["Corner", "0,0,0", "8,4,0", "3"]);
    close(r.center, [4.0, 2.0, 0.0]);
    close(axes(&r), [4.0, 2.0, 3.0]);
}

#[test]
fn vertical_puts_the_second_axis_on_the_cplane_normal() {
    let r = run(&["Vertical", "0,0,0", "0,5,0", "3", "2"]);
    close(axes(&r), [5.0, 3.0, 2.0]);
    close(r.x, [0.0, 1.0, 0.0]);
    close(r.y, [0.0, 0.0, 1.0]);
    // Right-handed: x cross y.
    close(r.z, [1.0, 0.0, 0.0]);
}
