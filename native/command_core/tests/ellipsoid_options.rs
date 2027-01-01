//! Issue #59: the options of Ellipsoid (`Corner`, `Diameter`, `FromFoci` with `MarkFoci`,
//! `Vertical`, `AroundCurve`). Expected values are worked by hand.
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

/// The construction plane of a front view.
fn front() -> CPlane {
    CPlane {
        origin: [0.0; 3],
        x: [1.0, 0.0, 0.0],
        y: UP,
        z: [0.0, -1.0, 0.0],
    }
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
fn every_step_lists_its_own_options() {
    let r = run(&[]);
    let want = "Ellipsoid center ( Corner  Diameter  FromFoci  Vertical  AroundCurve ):";
    assert_eq!(r.last.prompt, want);
    let mut r = run(&["0,0,0"]);
    assert_eq!(r.last.prompt, "End of first axis:");
    r.text("2,0,0");
    assert_eq!(r.last.prompt, "End of second axis:");
    r.text("3");
    assert_eq!(r.last.prompt, "End of third axis:");
    r.text("4");
    r.is([0.0; 3], [X, Y, UP], [2.0, 3.0, 4.0]);

    let prompts = |lines: &[&str]| {
        let mut out = Vec::new();
        for n in 1..=lines.len() {
            out.push(run(&lines[..n]).last.prompt);
        }
        out
    };
    assert_eq!(
        prompts(&["Corner", "0,0,0", "4,2,0"]),
        ["First corner:", "Other corner:", "End of third axis:"]
    );
    assert_eq!(
        prompts(&["Diameter", "0,0,0", "4,0,0", "1"]),
        [
            "Start of first axis:",
            "End of first axis:",
            "End of second axis:",
            "End of third axis:"
        ]
    );
    assert_eq!(
        prompts(&["FromFoci", "MarkFoci", "0,0,0", "4,0,0"]),
        [
            "First focus ( MarkFoci=No ):",
            "First focus ( MarkFoci=Yes ):",
            "Second focus ( MarkFoci=Yes ):",
            "Point on ellipsoid ( MarkFoci=Yes ):"
        ]
    );
    assert_eq!(
        prompts(&["Vertical", "0,0,0"]),
        ["Ellipsoid center:", "End of first axis:"]
    );
}

#[test]
fn corner_fills_the_rectangle_at_the_first_corners_height() {
    let mut r = run(&["Corner", "4,3,3", "-2,-1,9"]);
    let c = [1.0, 1.0, 3.0];
    let w = r.wires([1.0, 1.0, 8.0]);
    assert!(same(reach(&w, c, [X, Y, UP]), [3.0, 2.0, 5.0]));
    // Before the second corner: the flat section only.
    let flat = run(&["Corner", "4,3,3"]).wires([-2.0, -1.0, 9.0]);
    assert!(same(reach(&flat, c, [X, Y, UP]), [3.0, 2.0, 0.0]));
    // The third axis counts from the centre, wherever it is picked.
    r.at([1.0, 6.0, 3.0]);
    r.is(c, [X, Y, UP], [3.0, 2.0, 5.0]);
    // Typed corners are on the construction plane.
    let r = on(front(), &["Corner", "-2,-1", "4,3", "5"]);
    r.is([1.0, 0.0, 1.0], [X, UP, [0.0, -1.0, 0.0]], [3.0, 2.0, 5.0]);
}

#[test]
fn diameter_takes_both_ends_of_the_first_axis() {
    let mut r = run(&["Diameter", "2,0,0", "6,0,0"]);
    let c = [4.0, 0.0, 0.0];
    let w = r.wires([4.0, 3.0, 0.0]);
    assert!(same(reach(&w, c, [X, Y, UP]), [2.0, 3.0, 0.0]));
    r.at([4.0, 3.0, 0.0]);
    let w = r.wires([4.0, 0.0, 5.0]);
    assert!(same(reach(&w, c, [X, Y, UP]), [2.0, 3.0, 5.0]));
    r.at([4.0, 0.0, 5.0]);
    r.is(c, [X, Y, UP], [2.0, 3.0, 5.0]);
}

#[test]
fn diameter_keeps_both_picked_ends_off_the_plane() {
    let r = run(&["Diameter", "0,0,0", "0,3,4", "1", "2"]);
    let frame = [[0.0, 0.6, 0.8], [-1.0, 0.0, 0.0], [0.0, -0.8, 0.6]];
    r.is([0.0, 1.5, 2.0], frame, [2.5, 1.0, 2.0]);
    // Straight up, the second axis takes the construction plane's y.
    let r = run(&["Diameter", "0,0,0", "0,0,6", "1", "2"]);
    r.is([0.0, 0.0, 3.0], [UP, Y, [-1.0, 0.0, 0.0]], [3.0, 1.0, 2.0]);
}

#[test]
fn from_foci_is_round_about_its_foci() {
    for on in ["0,3,0", "0,0,3", "5,0,0", "-5,0,0"] {
        let r = run(&["FromFoci", "-4,0,0", "4,0,0", on]);
        let m = r.made();
        assert!(same(m.center, [0.0; 3]) && same(m.x, X), "{on}");
        assert!(same(cross(m.x, m.y), m.z) && near(dot(m.y, m.y), 1.0));
        let Shape::Ellipsoid { a, b, c } = m.shape else {
            panic!()
        };
        assert!(near(a, 5.0) && near(b, 3.0) && near(c, 3.0), "{on}");
        assert_eq!(m.foci, None, "MarkFoci is off by default");
    }
    // Foci above each other, and the point in line with them: no side is given.
    let m = run(&["FromFoci", "0,0,-4", "0,0,4", "0,0,5"]).made();
    assert!(same(m.x, UP) && near(dot(m.y, m.y), 1.0) && same(cross(m.x, m.y), m.z));
    assert!(near(dot(m.y, UP), 0.0), "{:?}", m.y);
    // Any other point is on the ellipsoid it makes, in space too.
    let (f1, f2, p) = ([1.0, 1.0, 0.0], [1.0, 1.0, 6.0], [3.0, 2.0, 5.0]);
    let mut r = run(&["FromFoci"]);
    r.at(f1);
    r.at(f2);
    let w = r.wires(p);
    r.at(p);
    let m = r.made();
    let Shape::Ellipsoid { a, b, c } = m.shape else {
        panic!()
    };
    let v = [0, 1, 2].map(|k| p[k] - m.center[k]);
    let on = [dot(v, m.x) / a, dot(v, m.y) / b, dot(v, m.z) / c];
    assert!(near(dot(on, on), 1.0), "{on:?}");
    assert!(near(a * a - b * b, 9.0) && near(b, c));
    assert!(same(reach(&w, m.center, [m.x, m.y, m.z]), [a, b, c]));
}

#[test]
fn mark_foci_hands_the_two_points_on() {
    let r = run(&["FromFoci", "MarkFoci=Yes", "-4,0,0", "4,0,0", "0,3,0"]);
    let m = r.made();
    let foci = [[-4.0, 0.0, 0.0], [4.0, 0.0, 0.0]];
    assert_eq!(m.foci.as_deref(), Some(&foci));
    assert_eq!(m.points()[5..], foci, "after the half-axes");
    // It can be switched at the last prompt too.
    let r = run(&["FromFoci", "-4,0,0", "4,0,0", "MarkFoci", "0,3,0"]);
    assert_eq!(r.made().foci.as_deref(), Some(&foci));
    // Nowhere else, and nothing is set by trying.
    for before in [&[][..], &["Corner"], &["0,0,0"]] {
        let mut r = run(before);
        r.text("MarkFoci");
        let why = "Ellipsoid: MarkFoci belongs to FromFoci -- choose FromFoci first";
        assert_eq!(r.last.message, why, "{before:?}");
    }
    let r = run(&["MarkFoci", "FromFoci"]);
    assert_eq!(r.last.prompt, "First focus ( MarkFoci=No ):");
}

#[test]
fn vertical_stands_the_second_axis_up() {
    let mut r = run(&["Vertical", "0,0,1", "3,0,7"]);
    let (c, frame) = ([0.0, 0.0, 1.0], [X, UP, [0.0, -1.0, 0.0]]);
    let w = r.wires([0.0, 0.0, 3.0]);
    assert!(same(reach(&w, c, frame), [3.0, 2.0, 0.0]));
    r.text("2");
    let w = r.wires([0.0, 1.5, 1.0]);
    assert!(same(reach(&w, c, frame), [3.0, 2.0, 1.5]));
    r.text("1.5");
    r.is(c, frame, [3.0, 2.0, 1.5]);
    // A number gives the first axis no direction; it is turned down as in the plain flow.
    let plain = run(&["0,0,1", "3"]).last.message;
    assert!(!plain.is_empty());
    assert_eq!(run(&["Vertical", "0,0,1", "3"]).last.message, plain);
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
}

#[test]
fn impossible_picks_are_refused_by_name_at_once() {
    for (lines, why) in [
        (vec!["Corner", "0,0,0", "4,0,0"], "differ in both"),
        (vec!["Corner", "0,0,0", "0,4,0"], "differ in both"),
        (vec!["Diameter", "1,0,0", "1,0,0"], "same point"),
        (vec!["FromFoci", "1,0,0", "1,0,0", "2,0,0"], "same point"),
        (
            vec!["FromFoci", "0,0,0", "4,0,0", "1,0,0"],
            "between the foci",
        ),
        (vec!["Vertical", "0,0,0", "0,0,5"], "no length"),
        (vec!["Corner", "0,0,0", "4,2,0", "0"], "got 2, 1, 0"),
        (
            vec!["Diameter", "0,0,0", "4,0,0", "-1", "1"],
            "got 2, -1, 1",
        ),
    ] {
        let r = run(&lines);
        assert!(r.last.effect.is_none(), "{lines:?}");
        let m = &r.last.message;
        assert!(m.starts_with("Ellipsoid: ") && m.contains(why), "{m}");
        assert!(r.last.prompt.is_empty(), "the command ended: {lines:?}");
    }
    for lines in [&["0,0,0", "Corner"][..], &["Diameter", "Corner"]] {
        let r = run(lines);
        assert!(r.last.message.contains("before the first point"));
    }
}

#[test]
fn nothing_is_drawn_before_an_axis_is_known() {
    for lines in [&["Corner"][..], &["FromFoci", "0,0,0"]] {
        let s = run(lines).s;
        assert_eq!(s.primitive_preview([1.0, 0.0, 0.0]), None, "{lines:?}");
    }
    // Diameter shows its whole first axis.
    let w = run(&["Diameter", "0,0,0"]).wires([4.0, 0.0, 0.0]);
    assert_eq!(w, vec![vec![[0.0; 3], [4.0, 0.0, 0.0]]]);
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
