//! Issue #59: Torus `Diameter`, Tube `BothSides`, and every option of TruncatedCone (the
//! size modes, the ways of making the base, `DirectionConstraint`). Expected values are
//! worked by hand.
use narwhal_command_core::engine::{CommandId, Input, Payload, Reply, Session, Transition};
use narwhal_command_core::primitives::{PrimitiveRequest, Shape, Supplied, Wanted};
use narwhal_command_core::protocol::Context;
use narwhal_pure_core::primitive_modes::PrimitiveFrame;

type P3 = [f64; 3];
const TC: CommandId = CommandId::TruncatedCone;
const UP: P3 = [0.0, 0.0, 1.0];

struct Run {
    s: Session,
    last: Reply,
    n: u64,
}

fn run(cmd: CommandId, lines: &[&str]) -> Run {
    let (s, last) = Session::new(cmd, 0, &Context::default());
    let mut r = Run {
        s: s.enable_primitive_modes(),
        last,
        n: 0,
    };
    for l in lines {
        r.text(l);
    }
    r
}

impl Run {
    fn feed(&mut self, i: Input) {
        self.n += 1;
        let (s, last) = self.s.feed(self.n, 0, i, &Context::default()).unwrap();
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

    fn prompt(&self, start: &str) {
        assert!(
            self.last.prompt.starts_with(start),
            "{start}: {:?}",
            self.last
        );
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

/// Every point is `radius` from `c`, in the plane with normal `z`.
fn ring(wire: &[P3], c: P3, radius: f64, z: P3) -> bool {
    wire.len() > 8
        && wire.iter().all(|p| {
            let v = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
            near(dot(v, z), 0.0) && near(dot(v, v).sqrt(), radius)
        })
}

fn rings(wires: &[Vec<P3>], c: P3, radius: f64, z: P3) -> bool {
    wires.iter().any(|w| ring(w, c, radius, z))
}

fn torus(r: &Run) -> (f64, f64) {
    match r.made().shape {
        Shape::Torus { major, minor } => (major, minor),
        s => panic!("{s:?}"),
    }
}

/// Base centre, axis, `(base radius, top radius, height)`, right-handed frame checked.
fn cone(r: &Run) -> (P3, P3, [f64; 3]) {
    let m = r.made();
    let c = [
        m.x[1] * m.y[2] - m.x[2] * m.y[1],
        m.x[2] * m.y[0] - m.x[0] * m.y[2],
        m.x[0] * m.y[1] - m.x[1] * m.y[0],
    ];
    assert!(same(c, m.z) && near(dot(m.x, m.y), 0.0) && near(dot(m.x, m.x), 1.0));
    match m.shape {
        Shape::TruncatedCone {
            radius,
            top,
            height,
            ..
        } => (m.center, m.z, [radius, top, height]),
        s => panic!("{s:?}"),
    }
}

#[test]
fn torus_diameter_halves_typed_and_picked_sizes() {
    let mut r = run(CommandId::Torus, &["0,0,0"]);
    r.prompt("Radius");
    r.text("Diameter");
    r.prompt("Diameter");
    r.text("10");
    r.prompt("Second diameter");
    r.text("3");
    assert_eq!(torus(&r), (5.0, 1.5));
    // Picked: 10 from the centre; then 3 above the ring of radius 5.
    let mut r = run(CommandId::Torus, &["0,0,0", "Diameter"]);
    r.at([10.0, 0.0, 0.0]);
    r.at([0.0, 5.0, 3.0]);
    let (major, minor) = torus(&r);
    assert!(near(major, 5.0) && near(minor, 1.5), "{major} {minor}");
}

#[test]
fn torus_size_mode_counts_from_the_prompt_it_is_typed_at() {
    let mut r = run(CommandId::Torus, &["0,0,0", "5", "Diameter"]);
    r.prompt("Second diameter");
    r.text("3");
    assert_eq!(torus(&r), (5.0, 1.5), "the first radius stays a radius");
    // `Radius` is offered in its place, and goes back.
    let mut r = run(CommandId::Torus, &["Diameter", "0,0,0", "10"]);
    assert!(r.last.prompt.contains("Radius"), "{}", r.last.prompt);
    r.text("Radius");
    r.prompt("Second radius");
    r.text("3");
    assert_eq!(torus(&r), (5.0, 3.0));
}

#[test]
fn torus_refuses_a_second_diameter_as_big_as_the_first() {
    let r = run(CommandId::Torus, &["0,0,0", "Diameter", "4", "4"]);
    assert!(r.last.effect.is_none());
    assert!(
        r.last.message.contains("got major 2, minor 2"),
        "{}",
        r.last.message
    );
}

#[test]
fn torus_preview_shows_what_a_click_would_make() {
    let r = run(CommandId::Torus, &["0,0,0", "Diameter"]);
    assert!(ring(&r.wires([10.0, 0.0, 0.0])[0], [0.0; 3], 5.0, UP));
    let r = run(CommandId::Torus, &["0,0,0", "Diameter", "10"]);
    let w = r.wires([8.0, 0.0, 0.0]);
    // 3 from the ring: a tube of radius 1.5, so 3.5 to 6.5 from the centre.
    let far = w
        .iter()
        .flatten()
        .map(|p| (p[0] * p[0] + p[1] * p[1]).sqrt())
        .fold(0.0, f64::max);
    assert!((far - 6.5).abs() < 1e-9, "{far}");
    let high = w.iter().flatten().map(|p| p[2]).fold(0.0, f64::max);
    assert!((high - 1.5).abs() < 1e-9, "{high}");
}

#[test]
fn tube_both_sides_spans_minus_h_to_h_about_the_base() {
    for height in ["7", "point"] {
        let mut r = run(CommandId::Tube, &["0,0,1", "3", "4", "BothSides"]);
        assert!(r.last.prompt.contains("BothSides=Yes"), "{}", r.last.prompt);
        if height == "point" {
            r.at([0.0, 0.0, 8.0]);
        } else {
            r.text(height);
        }
        let m = r.made();
        assert!(same(m.center, [0.0, 0.0, -6.0]), "{:?}", m.center);
        assert_eq!(
            m.shape,
            Shape::Tube {
                outer: 4.0,
                inner: 3.0,
                height: 14.0
            }
        );
    }
    // The default is the base up, as before.
    let m = run(CommandId::Tube, &["0,0,1", "3", "4", "7"]).made();
    assert_eq!(m.center, [0.0, 0.0, 1.0]);
}

#[test]
fn tube_preview_and_height_follow_the_axis() {
    let mut r = run(CommandId::Tube, &["0,0,0", "3", "4"]);
    assert_eq!(r.s.axis_constraint(), Some(([0.0; 3], UP)));
    let w = r.wires([0.0, 0.0, 5.0]);
    assert!(rings(&w, [0.0; 3], 4.0, UP) && rings(&w, [0.0, 0.0, 5.0], 3.0, UP));
    r.text("BothSides");
    let w = r.wires([0.0, 0.0, 5.0]);
    assert!(rings(&w, [0.0, 0.0, -5.0], 4.0, UP) && rings(&w, [0.0, 0.0, 5.0], 3.0, UP));
    assert!(!rings(&w, [0.0; 3], 4.0, UP));
}

#[test]
fn truncated_cone_sizes_can_be_diameter_circumference_and_area() {
    use std::f64::consts::PI;
    for (mode, of) in [
        ("Diameter", 0.5),
        ("Circumference", 1.0 / (2.0 * PI)),
        ("Area", 0.0),
    ] {
        let radius = |v: f64| {
            if mode == "Area" {
                (v / PI).sqrt()
            } else {
                v * of
            }
        };
        let mut r = run(TC, &["0,0,0"]);
        r.prompt("Radius at base");
        r.text(mode);
        r.prompt(&format!("{mode} at base"));
        r.text("6");
        r.text("5");
        r.prompt(&format!("{mode} at top"));
        r.text("2");
        let (c, z, [base, top, h]) = cone(&r);
        assert!(same(c, [0.0; 3]) && same(z, UP) && near(h, 5.0));
        assert!(near(base, radius(6.0)) && near(top, radius(2.0)), "{mode}");
    }
    // Typed at the top it leaves the base alone.
    let r = run(TC, &["0,0,0", "3", "5", "Diameter", "2"]);
    assert_eq!(cone(&r).2, [3.0, 1.0, 5.0]);
}

/// The ways of making the base, each giving radius 2 at the origin.
#[test]
fn truncated_cone_stands_on_each_kind_of_base() {
    for (lines, z) in [
        (vec!["2Point", "-2,0,0", "2,0,0"], UP),
        (vec!["3Point", "2,0,0", "0,2,0", "-2,0,0"], UP),
    ] {
        let mut r = run(TC, &lines);
        r.prompt("Top of truncated cone");
        assert_eq!(r.s.axis_constraint(), Some(([0.0; 3], z)), "{lines:?}");
        let w = r.wires([0.0, 0.0, 5.0]);
        assert!(ring(&w[0], [0.0; 3], 2.0, z), "{lines:?}");
        r.at([0.0, 0.0, 5.0]);
        r.prompt("Radius at top");
        let w = r.wires([1.0, 0.0, 5.0]);
        assert!(rings(&w, [0.0; 3], 2.0, z) && rings(&w, [0.0, 0.0, 5.0], 1.0, z));
        r.text("1");
        let (c, axis, sizes) = cone(&r);
        assert!(
            same(c, [0.0; 3]) && same(axis, z),
            "{lines:?}: {c:?} {axis:?}"
        );
        assert!(near(sizes[0], 2.0) && near(sizes[1], 1.0) && near(sizes[2], 5.0));
    }
    // A base standing on its edge: the three points are in the XZ plane.
    let r = run(TC, &["3Point", "2,0,0", "0,0,2", "-2,0,0", "5", "1"]);
    let (c, axis, _) = cone(&r);
    assert!(same(c, [0.0; 3]) && near(axis[1].abs(), 1.0), "{axis:?}");
}

#[test]
fn truncated_cone_vertical_takes_a_locked_or_picked_radius() {
    let mut r = run(TC, &["Vertical", "0,0,0"]);
    r.prompt("Radius at base");
    r.at([2.0, 0.0, 0.0]);
    r.text("5");
    r.text("1");
    assert_eq!(cone(&r).2, [2.0, 1.0, 5.0]);
    let mut r = run(TC, &["Vertical", "0,0,0", "Diameter", "6"]);
    r.at([9.0, 0.0, 0.0]);
    r.text("5");
    // Back to radii for the top only.
    r.text("Radius");
    r.text("1");
    assert_eq!(cone(&r).2, [3.0, 1.0, 5.0]);
}

#[test]
fn truncated_cone_goes_around_a_curve_and_fits_points() {
    let line = narwhal_command_core::curvature::CurvatureTarget::NurbsCurve {
        order: 2,
        knots: vec![0.0, 10.0],
        cvs: vec![0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0],
        rational: false,
        closed: false,
    };
    let mut r = run(TC, &["AroundCurve", "Line1"]);
    assert_eq!(r.s.primitive_wanted(), Some(Wanted::Curve("Line1".into())));
    r.supply(Supplied::Curve(Some(line)));
    r.prompt("Base of truncated cone on curve");
    r.at([4.0, 1.0, 0.0]);
    r.prompt("Radius at base");
    for l in ["2", "5", "1"] {
        r.text(l);
    }
    let (c, axis, sizes) = cone(&r);
    assert!(same(c, [4.0, 0.0, 0.0]) && near(axis[0].abs(), 1.0));
    assert_eq!(sizes, [2.0, 1.0, 5.0]);

    let mut r = run(TC, &["FitPoints"]);
    r.feed(Input::Text("Cloud"));
    r.text("");
    let w = r.s.primitive_wanted();
    assert_eq!(w, Some(Wanted::FitPoints(vec!["Cloud".into()])));
    let pts = vec![[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [-2.0, 0.0, 0.0]];
    r.supply(Supplied::FitPoints(vec![("Cloud".into(), pts)]));
    r.prompt("Top of truncated cone");
    r.text("5");
    r.text("1");
    let (c, _, sizes) = cone(&r);
    assert!(same(c, [0.0; 3]) && near(sizes[0], 2.0));
}

#[test]
fn truncated_cone_leans_to_the_picked_top() {
    let mut r = run(TC, &["DirectionConstraint=None", "0,0,0", "2"]);
    assert_eq!(r.s.axis_constraint(), None);
    let (end, z) = ([3.0, 0.0, 4.0], [0.6, 0.0, 0.8]);
    let w = r.wires(end);
    assert!(ring(&w[0], [0.0; 3], 2.0, z), "the base turns");
    assert!(w[1..].iter().flatten().any(|p| same(*p, end)));
    r.at(end);
    // The top's size is measured from the leaning top's centre.
    let w = r.wires([3.0, 1.0, 4.0]);
    assert!(rings(&w, end, 1.0, z));
    r.at([3.0, 1.0, 4.0]);
    let (c, axis, sizes) = cone(&r);
    assert!(same(c, [0.0; 3]) && same(axis, z), "{axis:?}");
    assert!(near(sizes[0], 2.0) && near(sizes[1], 1.0) && near(sizes[2], 5.0));
}

#[test]
fn truncated_cone_stands_on_a_tangent_circle() {
    let f = PrimitiveFrame {
        center: [3.0, 2.0, 0.0],
        radius: 2.0,
        xaxis: [0.0, -1.0, 0.0],
        yaxis: [1.0, 0.0, 0.0],
        zaxis: UP,
    };
    let mut r = run(TC, &["Tangent"]);
    assert_eq!(r.s.primitive_wanted(), Some(Wanted::Tangent));
    r.supply(Supplied::Tangent(Ok(f)));
    r.prompt("Top of truncated cone");
    r.text("5");
    r.text("1");
    let (c, axis, sizes) = cone(&r);
    assert!(same(c, f.center) && same(axis, UP));
    assert_eq!(sizes, [2.0, 1.0, 5.0]);
}

#[test]
fn truncated_cone_preview_before_the_height() {
    let r = run(TC, &["0,0,0", "Diameter"]);
    assert!(ring(&r.wires([4.0, 0.0, 0.0])[0], [0.0; 3], 2.0, UP));
    let mut r = run(TC, &["0,0,0", "2", "5", "Diameter"]);
    assert!(rings(&r.wires([2.0, 0.0, 5.0]), [0.0, 0.0, 5.0], 1.0, UP));
    r.at([2.0, 0.0, 5.0]);
    assert!(near(cone(&r).2[1], 1.0));
    // The height runs along the axis; a click below the base counts its distance, and the
    // preview shows that.
    let mut r = run(TC, &["0,0,0", "2"]);
    assert_eq!(r.s.axis_constraint(), Some(([0.0; 3], UP)));
    let w = r.wires([0.0, 0.0, -5.0]);
    assert!(w[1..].iter().flatten().any(|p| same(*p, [0.0, 0.0, 5.0])));
    r.at([0.0, 0.0, -5.0]);
    r.text("1");
    assert_eq!(cone(&r).2, [2.0, 1.0, 5.0]);
    // Half a base: no solid to show yet.
    let r = run(TC, &["3Point", "2,0,0"]);
    assert!(r.s.dynamic_preview(Some([0.0, 2.0, 0.0])).is_none());
}

#[test]
fn truncated_cone_refusals_name_the_reason() {
    for (lines, why) in [
        (vec!["2Point", "0,0,0", "4,0,0", "5", "2"], "two DIFFERENT"),
        (
            vec!["2Point", "0,0,0", "4,0,0", "-5", "1"],
            "positive height",
        ),
        (vec!["2Point", "1,0,0", "1,0,0"], "same point"),
        (vec!["3Point", "0,0,0", "1,0,0", "2,0,0"], "in a line"),
        (
            vec!["2Point", "0,0,0", "4,0,0", "Diameter"],
            "size mode is now diameter",
        ),
        (
            vec!["2Point", "0,0,0", "Diameter"],
            "the points fix the size",
        ),
        (vec!["0,0,0", "2Point"], "before the first point"),
    ] {
        let r = run(TC, &lines);
        assert!(r.last.effect.is_none(), "{lines:?}");
        assert!(
            r.last.message.contains(why),
            "{lines:?}: {}",
            r.last.message
        );
    }
}

#[test]
fn without_a_host_the_document_modes_are_refused_by_name() {
    for mode in ["Tangent", "AroundCurve", "FitPoints", "ProjectOsnap"] {
        let ctx = Context::default();
        let (s, _) = Session::new(TC, 0, &ctx);
        let (s, r) = s.feed(1, 0, Input::Text(mode), &ctx).unwrap();
        let want = format!("TruncatedCone: the {mode} option is not implemented yet");
        assert_eq!(r.message, want);
        assert_eq!(s.primitive_wanted(), None);
    }
}

#[test]
fn what_is_still_missing_says_so() {
    for (cmd, option) in [
        (CommandId::Torus, "FixInnerDimension"),
        (CommandId::Torus, "2Point"),
        (CommandId::Tube, "WallThickness"),
        (CommandId::Tube, "Diameter"),
    ] {
        let r = run(cmd, &[option]);
        let want = format!("the {option} option is not implemented yet");
        assert!(r.last.message.contains(&want), "{}", r.last.message);
    }
}
