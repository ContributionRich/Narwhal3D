//! Rotate `UseLastCenter`, Rotate3D `UseLastAxis` and `SurfaceNormal`: what the session asks
//! of its host and what it does with the answers (#61).
use narwhal_command_core::engine::{
    CommandId, Error, Input, Payload, Reply, Session, SurfaceStep, Transition,
};
use narwhal_command_core::protocol::{CPlane, Context};

const AXIS: [[f64; 3]; 2] = [[1.0, 2.0, 3.0], [1.0, 2.0, 5.0]];

fn start(command: CommandId, names: &[String]) -> Session {
    let ctx = Context {
        selection: names,
        ..Context::default()
    };
    Session::new(command, 0, &ctx).0
}

fn feed(s: &Session, n: u64, input: Input) -> (Session, Reply) {
    s.feed(n, 0, input, &Context::default()).unwrap()
}

#[test]
fn a_last_axis_is_taken_only_by_the_rotations_and_only_finite() {
    let names = ["A".to_string()];
    assert_eq!(
        start(CommandId::Move, &names).set_last_axis(AXIS).err(),
        Some(Error::Unsupported)
    );
    let s = start(CommandId::Rotate, &names);
    assert_eq!(
        s.set_last_axis([[f64::NAN; 3]; 2]).err(),
        Some(Error::Malformed)
    );
    assert!(s.set_last_axis(AXIS).is_ok());
}

#[test]
fn the_axis_of_a_pending_rotation_is_remembered_and_answers_the_next() {
    let names = ["A".to_string()];
    for (command, option, answers) in [
        (CommandId::Rotate, "UseLastCenter", &["1,2,3"][..]),
        (CommandId::Rotate3D, "UseLastAxis", &["1,2,3", "1,2,4"][..]),
    ] {
        let mut s = start(command, &names);
        for (n, text) in (1..).zip(answers) {
            s = feed(&s, n, Input::Text(text)).0;
        }
        assert_eq!(s.axis_remembers(), None, "nothing turned yet");
        let (s, r) = feed(&s, 9, Input::Text("90"));
        assert_eq!(r.transition, Transition::Effect);
        let axis = s.axis_remembers().unwrap();
        assert_eq!(axis, [[1.0, 2.0, 3.0], [1.0, 2.0, 4.0]]);
        let Payload::TransformObjects(_, want, _) = r.effect.unwrap().payload else {
            panic!("no transform");
        };
        let again = start(command, &names).set_last_axis(axis).unwrap();
        let (again, r) = feed(&again, 1, Input::Text(option));
        assert!(r.message.is_empty(), "{}", r.message);
        assert!(r.prompt.starts_with("Angle or first reference point"));
        let (_, r) = feed(&again, 2, Input::Text("90"));
        let Payload::TransformObjects(_, got, _) = r.effect.unwrap().payload else {
            panic!("no transform");
        };
        assert_eq!(got, want);
    }
}

#[test]
fn surface_normal_asks_the_host_for_a_surface_and_a_normal() {
    let names = ["A".to_string()];
    let s = start(CommandId::Rotate3D, &names);
    let refused = s.feed(1, 0, Input::Text("SurfaceNormal"), &Context::default());
    assert_eq!(refused.err(), Some(Error::Unsupported));
    let s = s.enable_surface_normal();
    assert_eq!(s.surface_step(), None);
    let (s, r) = feed(&s, 1, Input::Text("SurfaceNormal"));
    assert!(r.prompt.starts_with("Select surface for rotation axis"));
    assert_eq!(s.surface_step(), Some(SurfaceStep::NormalSurface));
    assert_eq!(s.active_modes(), ["SurfaceNormal"]);
    let (axis, _) = feed(
        &s.set_last_axis(AXIS).unwrap(),
        2,
        Input::Text("UseLastAxis"),
    );
    assert!(
        axis.active_modes().is_empty(),
        "the last axis was taken instead"
    );
    // An option word is still an option, and the turned object may be the surface.
    let (s, r) = feed(&s, 2, Input::Text("Copy=Yes"));
    assert_eq!(r.message, "Copy=Yes");
    let (s, r) = feed(&s, 3, Input::Text("A"));
    assert!(r.prompt.starts_with("Point on surface for rotation axis"));
    assert_eq!(s.surface_step(), Some(SurfaceStep::NormalPoint("A".into())));
    let plane = CPlane {
        z: [0.0, 0.6, 0.8],
        ..CPlane::WORLD_TOP
    };
    let ctx = Context {
        cplane: plane,
        ..Context::default()
    };
    let (s, r) = s.feed(4, 0, Input::Point([1.0, 2.0, 3.0]), &ctx).unwrap();
    assert!(r.prompt.starts_with("Angle or first reference point"));
    assert_eq!(s.surface_step(), None);
    let (s, r) = feed(&s, 5, Input::Text("45"));
    assert_eq!(r.transition, Transition::Effect);
    assert_eq!(s.axis_remembers(), Some([[1.0, 2.0, 3.0], [1.0, 2.6, 3.8]]));
}
