//! Issue #58: `Tangent` of Sphere, Cone and Cylinder (the host solves the circle) and
//! `DirectionConstraint` of Cone and Cylinder (`None` turns the base to the picked end).
use narwhal_command_core::engine::{CommandId, Input, Payload, Reply, Session, Transition};
use narwhal_command_core::primitives::{PrimitiveRequest, Shape, Supplied, Wanted};
use narwhal_command_core::protocol::{CPlane, Context};
use narwhal_pure_core::primitive_modes::PrimitiveFrame;

type P3 = [f64; 3];

struct Run {
    s: Session,
    last: Reply,
    n: u64,
    ctx: Context<'static>,
}

impl Run {
    fn new(cmd: CommandId, lines: &[&str]) -> Self {
        Self::on(cmd, CPlane::WORLD_TOP, lines)
    }

    fn on(cmd: CommandId, cplane: CPlane, lines: &[&str]) -> Self {
        let ctx = Context {
            cplane,
            ..Context::default()
        };
        let (s, last) = Session::new(cmd, 0, &ctx);
        let mut r = Self {
            s: s.enable_primitive_modes(),
            last,
            n: 0,
            ctx,
        };
        for l in lines {
            r.text(l);
        }
        r
    }

    fn feed(&mut self, i: Input) {
        self.n += 1;
        let (s, last) = self.s.feed(self.n, 0, i, &self.ctx).unwrap();
        (self.s, self.last) = (s, last);
    }

    fn text(&mut self, l: &str) {
        self.feed(Input::Text(l));
    }

    fn supply(&mut self, d: Supplied) {
        self.n += 1;
        let (s, last) = self.s.feed_primitive_data(self.n, 0, d, &self.ctx).unwrap();
        (self.s, self.last) = (s, last);
    }

    fn made(&self) -> PrimitiveRequest {
        assert_eq!(
            self.last.transition,
            Transition::Effect,
            "{}",
            self.last.message
        );
        let Payload::CreatePrimitive(r) = &self.last.effect.as_ref().unwrap().payload else {
            panic!("not a primitive");
        };
        (**r).clone()
    }
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn near(a: P3, b: P3) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < 1e-12)
}

/// A right-handed orthonormal frame with this z.
fn framed(r: &PrimitiveRequest, z: P3) {
    let (x, y) = (r.x, r.y);
    let c = [
        x[1] * y[2] - x[2] * y[1],
        x[2] * y[0] - x[0] * y[2],
        x[0] * y[1] - x[1] * y[0],
    ];
    assert!(near(c, r.z) && near(r.z, z), "{x:?} {y:?} {:?}", r.z);
    for (a, b, w) in [(x, x, 1.0), (y, y, 1.0), (x, y, 0.0)] {
        assert!((dot(a, b) - w).abs() < 1e-12);
    }
}

fn size(r: &PrimitiveRequest) -> (f64, f64) {
    match r.shape {
        Shape::Cylinder { radius, height, .. } | Shape::Cone { radius, height, .. } => {
            (radius, height)
        }
        Shape::Sphere { radius, .. } => (radius, 0.0),
        _ => panic!("{:?}", r.shape),
    }
}

/// The circle at (3, 2, 0) of radius 2 in the XY plane.
fn circle() -> PrimitiveFrame {
    PrimitiveFrame {
        center: [3.0, 2.0, 0.0],
        radius: 2.0,
        xaxis: [0.0, -1.0, 0.0],
        yaxis: [1.0, 0.0, 0.0],
        zaxis: [0.0, 0.0, 1.0],
    }
}

const BOTH: [CommandId; 2] = [CommandId::Cylinder, CommandId::Cone];

#[test]
fn vertical_is_the_default_and_keeps_the_end_on_the_base_axis() {
    for cmd in BOTH {
        let mut r = Run::new(cmd, &["0,0,0", "2"]);
        assert!(r.last.prompt.starts_with("End of c"), "{}", r.last.prompt);
        assert_eq!(
            r.s.axis_constraint(),
            Some(([0.0; 3], [0.0, 0.0, 1.0])),
            "{cmd:?}"
        );
        r.feed(Input::Point([0.0, 0.0, 5.0]));
        framed(&r.made(), [0.0, 0.0, 1.0]);
    }
}

#[test]
fn none_turns_the_base_to_face_the_picked_end() {
    for cmd in BOTH {
        let mut r = Run::new(cmd, &["DirectionConstraint=None", "1,0,0", "2"]);
        assert_eq!(r.s.axis_constraint(), None, "{cmd:?}: the cursor is free");
        r.feed(Input::Point([4.0, 0.0, 4.0]));
        let m = r.made();
        assert_eq!(m.center, [1.0, 0.0, 0.0]);
        let (radius, height) = size(&m);
        assert!((radius - 2.0).abs() < 1e-12 && (height - 5.0).abs() < 1e-12);
        framed(&m, [0.6, 0.0, 0.8]);
    }
}

#[test]
fn an_end_along_the_base_x_axis_still_gives_a_frame() {
    for cmd in BOTH {
        for end in [[7.0, 0.0, 0.0], [0.0, 7.0, 0.0], [0.0, 0.0, -7.0]] {
            let mut r = Run::new(cmd, &["DirectionConstraint=None", "0,0,0", "2"]);
            r.feed(Input::Point(end));
            framed(&r.made(), end.map(|v| v / 7.0));
        }
    }
}

#[test]
fn a_typed_height_stays_on_the_base_axis() {
    for cmd in BOTH {
        let r = Run::new(cmd, &["DirectionConstraint=None", "0,0,0", "2", "3"]);
        framed(&r.made(), [0.0, 0.0, 1.0]);
        assert_eq!(size(&r.made()), (2.0, 3.0));
    }
}

#[test]
fn none_with_both_sides_goes_both_ways_along_the_picked_direction() {
    let mut r = Run::new(
        CommandId::Cylinder,
        &["DirectionConstraint=None", "0,0,0", "2", "BothSides"],
    );
    r.feed(Input::Point([3.0, 0.0, 4.0]));
    let m = r.made();
    assert!(near(m.center, [-3.0, 0.0, -4.0]), "{:?}", m.center);
    assert!((size(&m).1 - 10.0).abs() < 1e-12);
    framed(&m, [0.6, 0.0, 0.8]);
}

#[test]
fn none_works_from_a_construction_mode_too() {
    for cmd in BOTH {
        let mut r = Run::new(
            cmd,
            &["DirectionConstraint=None", "2Point", "-2,0,0", "2,0,0"],
        );
        assert_eq!(r.s.axis_constraint(), None);
        r.feed(Input::Point([0.0, 3.0, 4.0]));
        let m = r.made();
        assert!(near(m.center, [0.0; 3]));
        assert!((size(&m).0 - 2.0).abs() < 1e-12 && (size(&m).1 - 5.0).abs() < 1e-12);
        framed(&m, [0.0, 0.6, 0.8]);
    }
}

#[test]
fn the_end_on_the_base_centre_is_refused() {
    for cmd in BOTH {
        let mut r = Run::new(cmd, &["DirectionConstraint=None", "0,0,0", "2"]);
        r.feed(Input::Point([0.0; 3]));
        assert!(r.last.effect.is_none(), "{cmd:?}");
        assert!(r.last.message.contains("positive"), "{}", r.last.message);
    }
}

#[test]
fn a_wrong_direction_is_refused_and_the_option_can_go_back() {
    for cmd in BOTH {
        let mut r = Run::new(cmd, &["DirectionConstraint=None", "0,0,0", "2"]);
        r.text("DirectionConstraint=Sideways");
        assert!(r.last.effect.is_none());
        assert_eq!(r.s.axis_constraint(), None, "unchanged");
        r.text("DirectionConstraint=Vertical");
        assert!(r.s.axis_constraint().is_some());
    }
}

/// Every base point is `radius` from `c` in the plane with normal `z`.
fn round(wire: &[P3], c: P3, radius: f64, z: P3) -> bool {
    wire.iter().all(|p| {
        let v = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
        dot(v, z).abs() < 1e-9 && (dot(v, v).sqrt() - radius).abs() < 1e-9
    })
}

#[test]
fn the_preview_turns_with_the_cursor() {
    for cmd in BOTH {
        let r = Run::new(cmd, &["DirectionConstraint=None", "0,0,0", "2"]);
        let end = [3.0, 0.0, 4.0];
        let wires = r.s.dynamic_preview(Some(end)).expect("a preview");
        let z = [0.6, 0.0, 0.8];
        assert!(round(&wires[0], [0.0; 3], 2.0, z), "{cmd:?} base");
        if cmd == CommandId::Cylinder {
            assert!(round(&wires[1], end, 2.0, z), "top");
        } else {
            assert!(
                wires[1..].iter().flatten().any(|p| near(*p, end)),
                "the tip is at the cursor: {wires:?}"
            );
        }
    }
}

#[test]
fn a_tangent_circle_is_the_base_of_cone_and_cylinder() {
    for cmd in BOTH {
        let mut r = Run::new(cmd, &["Solid=No", "Tangent"]);
        assert_eq!(r.s.primitive_wanted(), Some(Wanted::Tangent));
        r.supply(Supplied::Tangent(Ok(circle())));
        assert_eq!(r.s.primitive_wanted(), None, "asked once");
        assert!(r.last.prompt.starts_with("End of c"), "{}", r.last.prompt);
        assert_eq!(
            r.s.axis_constraint(),
            Some(([3.0, 2.0, 0.0], [0.0, 0.0, 1.0]))
        );
        let wires = r.s.dynamic_preview(Some([3.0, 2.0, 6.0])).expect("preview");
        assert!(round(&wires[0], [3.0, 2.0, 0.0], 2.0, [0.0, 0.0, 1.0]));
        if cmd == CommandId::Cylinder {
            assert!(round(&wires[1], [3.0, 2.0, 6.0], 2.0, [0.0, 0.0, 1.0]));
        } else {
            assert!(wires[1..]
                .iter()
                .flatten()
                .any(|p| near(*p, [3.0, 2.0, 6.0])));
        }
        r.text("5");
        let m = r.made();
        assert_eq!(m.center, [3.0, 2.0, 0.0]);
        assert_eq!(size(&m), (2.0, 5.0));
        assert!(matches!(
            m.shape,
            Shape::Cylinder { solid: false, .. } | Shape::Cone { solid: false, .. }
        ));
        framed(&m, [0.0, 0.0, 1.0]);
    }
}

#[test]
fn a_tangent_circle_is_a_sphere_at_once() {
    let mut r = Run::new(CommandId::Sphere, &["Tangent"]);
    r.supply(Supplied::Tangent(Ok(circle())));
    let m = r.made();
    assert_eq!((m.center, size(&m).0), ([3.0, 2.0, 0.0], 2.0));
}

#[test]
fn a_tangent_base_leans_with_direction_constraint_none() {
    let mut r = Run::new(CommandId::Cone, &["DirectionConstraint=None", "Tangent"]);
    r.supply(Supplied::Tangent(Ok(circle())));
    r.feed(Input::Point([6.0, 2.0, 4.0]));
    framed(&r.made(), [0.6, 0.0, 0.8]);
}

#[test]
fn no_tangent_circle_ends_the_command_with_the_reason() {
    for cmd in [CommandId::Sphere, CommandId::Cone, CommandId::Cylinder] {
        let mut r = Run::new(cmd, &["Tangent"]);
        r.supply(Supplied::Tangent(Err("no circle".into())));
        assert_eq!(r.last.message, "no circle");
        assert_eq!(r.last.transition, Transition::Cancelled);
        assert!(r.last.effect.is_none());
    }
}

#[test]
fn tangent_without_a_host_is_refused_by_name() {
    for cmd in [CommandId::Sphere, CommandId::Cone, CommandId::Cylinder] {
        let ctx = Context::default();
        let (s, _) = Session::new(cmd, 0, &ctx);
        let (s, r) = s.feed(1, 0, Input::Text("Tangent"), &ctx).unwrap();
        assert!(
            r.message
                .contains("the Tangent option is not implemented yet"),
            "{}",
            r.message
        );
        assert_eq!(s.primitive_wanted(), None);
    }
}

#[test]
fn tangent_is_chosen_before_the_first_point() {
    for cmd in [CommandId::Sphere, CommandId::Cone, CommandId::Cylinder] {
        let r = Run::new(cmd, &["0,0,0", "Tangent"]);
        assert_eq!(r.s.primitive_wanted(), None, "{cmd:?}: {}", r.last.message);
        assert!(r.last.effect.is_none());
    }
}

#[test]
fn a_tilted_construction_plane_keeps_its_own_vertical() {
    let plane = CPlane {
        origin: [0.0; 3],
        x: [0.0, 1.0, 0.0],
        y: [0.0, 0.0, 1.0],
        z: [1.0, 0.0, 0.0],
    };
    let mut r = Run::on(
        CommandId::Cone,
        plane,
        &["DirectionConstraint=None", "0,0,0", "2"],
    );
    r.feed(Input::Point([0.0, 0.0, 5.0]));
    framed(&r.made(), [0.0, 0.0, 1.0]);
    let r = Run::on(CommandId::Cone, plane, &["0,0,0", "2", "5"]);
    framed(&r.made(), [1.0, 0.0, 0.0]);
}

#[test]
fn project_osnap_asks_the_host_and_stays_in_the_command() {
    for cmd in [CommandId::Sphere, CommandId::Cone, CommandId::Cylinder] {
        let mut r = Run::new(cmd, &["0,0,0"]);
        let prompt = r.last.prompt.clone();
        for (on, said) in [(true, "Yes"), (false, "No")] {
            r.text("ProjectOsnap");
            assert_eq!(r.s.primitive_wanted(), Some(Wanted::ProjectOsnap));
            r.supply(Supplied::ProjectOsnap(on));
            assert!(
                r.last.message.ends_with(&format!(": ProjectOsnap={said}")),
                "{}",
                r.last.message
            );
            assert_eq!(r.s.primitive_wanted(), None);
            assert_eq!(r.last.prompt, prompt, "the same question");
        }
        r.text("2");
        if cmd != CommandId::Sphere {
            r.text("3");
        }
        assert_eq!(size(&r.made()).0, 2.0);
    }
}
