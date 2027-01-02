//! Issue #59: Ellipsoid's `MarkFoci` (in `FromFoci`) and `AroundCurve`. Its other options
//! are in `ellipsoid_modes.rs`. Expected values are worked by hand.
use narwhal_command_core::curvature::CurvatureTarget;
use narwhal_command_core::engine::{CommandId, Input, Payload, Reply, Session, Transition};
use narwhal_command_core::primitives::{PrimitiveRequest, Shape, Supplied, Wanted};
use narwhal_command_core::protocol::{CPlane, Context};

type P3 = [f64; 3];
const UP: P3 = [0.0, 0.0, 1.0];

struct Run {
    s: Session,
    last: Reply,
    n: u64,
    plane: CPlane,
}

fn on(plane: CPlane, lines: &[&str]) -> Run {
    let ctx = Context {
        cplane: plane,
        ..Context::default()
    };
    let (s, last) = Session::new(CommandId::Ellipsoid, 0, &ctx);
    let mut r = Run {
        s: s.enable_primitive_modes(),
        last,
        n: 0,
        plane,
    };
    for l in lines {
        r.text(l);
    }
    r
}

fn run(lines: &[&str]) -> Run {
    on(Context::default().cplane, lines)
}

impl Run {
    fn feed(&mut self, i: Input) {
        self.n += 1;
        let ctx = Context {
            cplane: self.plane,
            ..Context::default()
        };
        let (s, last) = self.s.feed(self.n, 0, i, &ctx).unwrap();
        (self.s, self.last) = (s, last);
    }

    fn text(&mut self, l: &str) {
        self.feed(Input::Text(l));
    }

    fn at(&mut self, p: P3) {
        self.feed(Input::Point(p));
    }

    fn supply(&mut self, d: Supplied) {
        self.n += 1;
        let (s, last) = self
            .s
            .feed_primitive_data(self.n, 0, d, &Context::default())
            .unwrap();
        (self.s, self.last) = (s, last);
    }

    fn made(&self) -> PrimitiveRequest {
        let (t, m) = (&self.last.transition, &self.last.message);
        assert_eq!(*t, Transition::Effect, "{m} / {}", self.last.prompt);
        match &self.last.effect.as_ref().unwrap().payload {
            Payload::CreatePrimitive(r) => (**r).clone(),
            _ => panic!("not a primitive"),
        }
    }

    fn wires(&self, cursor: P3) -> Vec<Vec<P3>> {
        self.s.dynamic_preview(Some(cursor)).expect("a preview")
    }

    /// The centre, the frame and the half-axes, with the frame checked.
    fn is(&self, center: P3, frame: [P3; 3], half: P3) {
        let m = self.made();
        let Shape::Ellipsoid { a, b, c } = m.shape else {
            panic!("{:?}", m.shape)
        };
        assert!(same(m.center, center), "{:?}", m.center);
        for (k, v) in [m.x, m.y, m.z].into_iter().enumerate() {
            assert!(same(v, frame[k]), "axis {k}: {v:?}");
        }
        assert!(same([a, b, c], half), "{a} {b} {c}");
        assert!(same(cross(m.x, m.y), m.z), "right-handed");
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn same(a: P3, b: P3) -> bool {
    (0..3).all(|k| near(a[k], b[k]))
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// How far the wires reach from `center` along each of `axes`, both ways alike.
fn reach(w: &[Vec<P3>], center: P3, axes: [P3; 3]) -> P3 {
    axes.map(|axis| {
        let along = |p: &P3| dot([0, 1, 2].map(|k| p[k] - center[k]), axis);
        let far = w.iter().flatten().map(along).fold(0.0, f64::max);
        let back = w.iter().flatten().map(along).fold(0.0, f64::min);
        assert!((far + back).abs() < 1e-9, "{far} {back}");
        far
    })
}

const X: P3 = [1.0, 0.0, 0.0];
const Y: P3 = [0.0, 1.0, 0.0];

#[test]
fn mark_foci_shows_only_where_it_works() {
    let prompt = |lines: &[&str]| run(lines).last.prompt;
    let want = "Ellipsoid center ( Corner  Diameter  FromFoci  Vertical  AroundCurve ):";
    assert_eq!(prompt(&[]), want);
    assert_eq!(prompt(&["FromFoci"]), "First focus ( MarkFoci=No ):");
    assert_eq!(
        prompt(&["FromFoci", "MarkFoci"]),
        "First focus ( MarkFoci=Yes ):"
    );
    assert_eq!(
        prompt(&["FromFoci", "MarkFoci", "-4,0,0", "4,0,0", "0,3,0"]),
        "End of third axis ( MarkFoci=Yes ):"
    );
    assert_eq!(prompt(&["AroundCurve"]), "Select curve:");
}

#[test]
fn mark_foci_hands_the_two_points_on() {
    let r = run(&["FromFoci", "MarkFoci=Yes", "-4,0,0", "4,0,0", "0,3,0", "2"]);
    let m = r.made();
    let foci = [[-4.0, 0.0, 0.0], [4.0, 0.0, 0.0]];
    assert_eq!(m.foci.as_deref(), Some(&foci));
    assert_eq!(m.points()[5..], foci, "after the half-axes");
    // The ellipsoid is the one without the option.
    r.is([0.0; 3], [X, Y, UP], [5.0, 3.0, 2.0]);
    let plain = run(&["FromFoci", "-4,0,0", "4,0,0", "0,3,0", "2"]).made();
    assert_eq!(plain.foci, None, "off by default");
    assert_eq!(PrimitiveRequest { foci: None, ..m }, plain);
    // It can be switched at the last prompt too.
    let r = run(&["FromFoci", "-4,0,0", "4,0,0", "0,3,0", "MarkFoci", "2"]);
    assert_eq!(r.made().foci.as_deref(), Some(&foci));
    // Nowhere else, and nothing is set by trying.
    for before in [&[][..], &["Corner"], &["0,0,0"]] {
        let mut r = run(before);
        r.text("MarkFoci");
        let why = "Ellipsoid: MarkFoci is not implemented outside FromFoci -- choose FromFoci \
                   first";
        assert_eq!(r.last.message, why, "{before:?}");
    }
    let r = run(&["MarkFoci", "FromFoci"]);
    assert_eq!(r.last.prompt, "First focus ( MarkFoci=No ):");
}

#[test]
fn a_mode_is_chosen_once_before_the_first_point() {
    for lines in [
        &["0,0,0", "AroundCurve"][..],
        &["Corner", "AroundCurve"],
        &["AroundCurve", "Corner"],
        &["AroundCurve", "AroundCurve"],
    ] {
        let r = run(lines);
        let m = &r.last.message;
        assert!(m.contains("before the first point"), "{lines:?}: {m}");
    }
}

fn line() -> CurvatureTarget {
    CurvatureTarget::NurbsCurve {
        order: 2,
        knots: vec![0.0, 10.0],
        cvs: vec![0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0],
        rational: false,
        closed: false,
    }
}

#[test]
fn around_curve_lies_square_to_the_curve() {
    let mut r = run(&["AroundCurve", "Line1"]);
    assert_eq!(r.s.primitive_wanted(), Some(Wanted::Curve("Line1".into())));
    r.supply(Supplied::Curve(Some(line())));
    assert_eq!(r.last.prompt, "Ellipsoid center on curve:");
    r.at([4.0, 1.0, 0.0]);
    assert_eq!(r.last.prompt, "End of first axis:");
    // The pick counts square to the curve.
    let c = [4.0, 0.0, 0.0];
    assert_eq!(
        r.wires([9.0, 2.0, 0.0]),
        vec![vec![c, [4.0, 2.0, 0.0]]],
        "the first axis as it will be"
    );
    r.at([9.0, 2.0, 0.0]);
    r.text("3");
    r.text("5");
    r.is(c, [Y, UP, X], [2.0, 3.0, 5.0]);

    let mut r = run(&["AroundCurve", "Box1"]);
    r.supply(Supplied::Curve(None));
    r.at([4.0, 1.0, 0.0]);
    assert_eq!(r.last.message, "Ellipsoid: 'Box1' is not a curve");
    let mut r = run(&["AroundCurve", "Line1"]);
    r.supply(Supplied::Curve(Some(line())));
    r.at([4.0, 1.0, 0.0]);
    r.at([9.0, 0.0, 0.0]);
    assert!(r.last.message.contains("square to the curve"));
    assert!(r.last.effect.is_none());
    assert!(r.last.prompt.is_empty(), "the command ended");
    let mut r = run(&["AroundCurve", "Line1"]);
    r.supply(Supplied::Curve(Some(line())));
    r.at([4.0, 0.0, 0.0]);
    assert_eq!(r.s.primitive_preview([4.0, 0.0, 0.0]), None, "no axis yet");
    r.at([4.0, 2.0, 0.0]);
    // The wires reach the picked second axis, then the third.
    let c = [4.0, 0.0, 0.0];
    let w = r.wires([4.0, 0.0, 3.0]);
    assert!(same(reach(&w, c, [Y, UP, X]), [2.0, 3.0, 0.0]));
    r.text("3");
    let w = r.wires([9.0, 0.0, 0.0]);
    assert!(same(reach(&w, c, [Y, UP, X]), [2.0, 3.0, 5.0]));
    r.text("0");
    let m = &r.last.message;
    assert!(m.ends_with("must be positive (got 2, 3, 0)"), "{m}");
}

#[test]
fn without_a_host_around_curve_is_refused_by_name() {
    let ctx = Context::default();
    let (s, _) = Session::new(CommandId::Ellipsoid, 0, &ctx);
    let (s, r) = s.feed(1, 0, Input::Text("AroundCurve"), &ctx).unwrap();
    let want = "Ellipsoid: the AroundCurve option is not implemented yet";
    assert_eq!(r.message, want);
    assert_eq!(s.primitive_wanted(), None);
}
