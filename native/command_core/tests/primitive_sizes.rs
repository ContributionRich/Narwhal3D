//! Issue #59: the options of Torus, Tube and TruncatedCone (the size modes, the ways of
//! making the base, `DirectionConstraint`, Tube's `BothSides`). Expected values are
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

const RING: CommandId = CommandId::Torus;
const TUBE: CommandId = CommandId::Tube;

/// The base circle: centre, axis, radius, with the frame checked.
fn base(r: &Run) -> (P3, P3, f64) {
    let m = r.made();
    let c = [
        m.x[1] * m.y[2] - m.x[2] * m.y[1],
        m.x[2] * m.y[0] - m.x[0] * m.y[2],
        m.x[0] * m.y[1] - m.x[1] * m.y[0],
    ];
    assert!(same(c, m.z) && near(dot(m.x, m.y), 0.0) && near(dot(m.x, m.x), 1.0));
    match m.shape {
        Shape::Torus { major, minor } => {
            assert!(near(minor, 1.0), "{minor}");
            (m.center, m.z, major)
        }
        // The first wall is the outer one in these tests.
        Shape::Tube {
            outer,
            inner,
            height,
        } => {
            assert!(near(inner, 1.0) && near(height, 5.0), "{inner} {height}");
            (m.center, m.z, outer)
        }
        s => panic!("{s:?}"),
    }
}

fn finish(r: &mut Run, cmd: CommandId) {
    r.prompt(if cmd == TUBE {
        "Radius"
    } else {
        "Second radius"
    });
    r.text("1");
    if cmd == TUBE {
        r.prompt("End of tube");
        r.text("5");
    }
}

/// Whether the wires of a torus (major 2, minor 1) about `c` and `z` are drawn.
fn on_torus(w: &[Vec<P3>], c: P3, z: P3) -> bool {
    // The first wire is the middle line of the ring.
    w.len() > 1
        && ring(&w[0], c, 2.0, z)
        && w[1..].iter().flatten().all(|p| {
            let v = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
            let h = dot(v, z);
            let rho = (dot(v, v) - h * h).max(0.0).sqrt();
            near(((rho - 2.0) * (rho - 2.0) + h * h).sqrt(), 1.0)
        })
}

#[test]
fn torus_and_tube_stand_on_each_kind_of_base() {
    for cmd in [RING, TUBE] {
        for (lines, axis) in [
            (vec!["2Point", "-2,0,0", "2,0,0"], 2),
            (vec!["3Point", "2,0,0", "0,2,0", "-2,0,0"], 2),
            // Standing on its edge.
            (vec!["3Point", "2,0,0", "0,0,2", "-2,0,0"], 1),
            // A typed radius, then a click that only confirms it.
            (vec!["Vertical", "0,0,0", "2", "9,0,0"], 2),
        ] {
            let mut r = run(cmd, &lines);
            finish(&mut r, cmd);
            let (c, z, radius) = base(&r);
            assert!(same(c, [0.0; 3]) && near(radius, 2.0), "{lines:?} {c:?}");
            assert!(near(z[axis].abs(), 1.0), "{lines:?} {z:?}");
        }
    }
}

#[test]
fn torus_and_tube_ask_in_their_own_words() {
    let mut r = run(RING, &["Vertical"]);
    r.prompt("Center of torus (");
    r.text("0,0,0");
    r.prompt("Radius");
    let mut r = run(TUBE, &["Vertical"]);
    r.prompt("Base of tube (");
    r.text("0,0,0");
    r.prompt("Radius");
}

#[test]
fn torus_and_tube_go_around_a_curve_and_fit_points() {
    for cmd in [RING, TUBE] {
        let line = narwhal_command_core::curvature::CurvatureTarget::NurbsCurve {
            order: 2,
            knots: vec![0.0, 10.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0],
            rational: false,
            closed: false,
        };
        let mut r = run(cmd, &["AroundCurve", "Line1"]);
        assert_eq!(r.s.primitive_wanted(), Some(Wanted::Curve("Line1".into())));
        r.supply(Supplied::Curve(Some(line)));
        r.prompt(if cmd == RING {
            "Center of torus on curve"
        } else {
            "Base of tube on curve"
        });
        r.at([4.0, 1.0, 0.0]);
        r.text("2");
        finish(&mut r, cmd);
        let (c, z, radius) = base(&r);
        assert!(same(c, [4.0, 0.0, 0.0]) && near(z[0].abs(), 1.0) && near(radius, 2.0));

        let mut r = run(cmd, &["FitPoints", "Cloud", ""]);
        let pts = vec![[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [-2.0, 0.0, 0.0]];
        r.supply(Supplied::FitPoints(vec![("Cloud".into(), pts)]));
        finish(&mut r, cmd);
        let (c, _, radius) = base(&r);
        assert!(same(c, [0.0; 3]) && near(radius, 2.0));
    }
}

#[test]
fn torus_and_tube_stand_on_a_tangent_circle() {
    for cmd in [RING, TUBE] {
        let f = PrimitiveFrame {
            center: [3.0, 2.0, 0.0],
            radius: 2.0,
            xaxis: [0.0, -1.0, 0.0],
            yaxis: [1.0, 0.0, 0.0],
            zaxis: UP,
        };
        let mut r = run(cmd, &["Tangent"]);
        assert_eq!(r.s.primitive_wanted(), Some(Wanted::Tangent));
        r.supply(Supplied::Tangent(Ok(f)));
        finish(&mut r, cmd);
        assert_eq!(base(&r), (f.center, UP, 2.0));
    }
}

#[test]
fn picked_second_sizes_count_from_the_base_that_was_made() {
    // The ring stands in the XZ plane about the origin: 1 outside it.
    let mut r = run(RING, &["3Point", "2,0,0", "0,0,2", "-2,0,0"]);
    let (at, y) = ([0.0, 0.0, 3.0], [0.0, 1.0, 0.0]);
    assert!(on_torus(&r.wires(at), [0.0; 3], y));
    r.at(at);
    assert_eq!(base(&r).2, 2.0);
    // The tube's base is about (4,0,0): a wall 1 from there.
    let mut r = run(TUBE, &["2Point", "2,0,0", "6,0,0"]);
    let c = [4.0, 0.0, 0.0];
    assert!(rings(&r.wires([4.0, 1.0, 0.0]), c, 1.0, UP));
    r.at([4.0, 1.0, 0.0]);
    assert_eq!(r.s.axis_constraint(), Some((c, UP)));
    let w = r.wires([4.0, 0.0, 5.0]);
    assert!(rings(&w, c, 2.0, UP) && rings(&w, [4.0, 0.0, 5.0], 1.0, UP));
    r.at([4.0, 0.0, 5.0]);
    assert!(same(base(&r).0, c));
}

#[test]
fn torus_tilts_to_the_picked_radius_point() {
    let none = "DirectionConstraint=None";
    // The default keeps the ring flat and counts the whole distance.
    let mut r = run(RING, &["0,0,0"]);
    r.at([1.2, 0.0, 1.6]);
    r.text("1");
    assert_eq!(base(&r).1, UP);
    let (at, z) = ([1.2, 0.0, 1.6], [-0.8, 0.0, 0.6]);
    let mut r = run(RING, &[none, "0,0,0"]);
    let w = r.wires(at);
    assert!(ring(&w[0], [0.0; 3], 2.0, z), "the circle tilts");
    r.at(at);
    // 1 off the tilted ring, along its axis.
    let off = [0.4, 0.0, 2.2];
    assert!(on_torus(&r.wires(off), [0.0; 3], z));
    r.at(off);
    let (c, axis, radius) = base(&r);
    assert!(same(c, [0.0; 3]) && same(axis, z) && near(radius, 2.0));
    // Straight above the centre: an upright ring through the point.
    let mut r = run(RING, &[none, "0,0,0"]);
    r.at([0.0, 0.0, 2.0]);
    r.text("1");
    let (_, axis, radius) = base(&r);
    assert!(near(axis[2], 0.0) && near(radius, 2.0), "{axis:?}");
    // A typed radius has no direction.
    let mut r = run(RING, &[none, "0,0,0", "2"]);
    r.text("1");
    assert_eq!(base(&r).1, UP);
}

#[test]
fn torus_tilts_with_a_diameter_too() {
    let mut r = run(RING, &["DirectionConstraint=None", "Diameter", "0,0,0"]);
    let (at, z) = ([2.4, 0.0, 3.2], [-0.8, 0.0, 0.6]);
    assert!(ring(&r.wires(at)[0], [0.0; 3], 2.0, z));
    r.at(at);
    r.text("2");
    let (_, axis, radius) = base(&r);
    assert!(same(axis, z) && near(radius, 2.0));
}

#[test]
fn tube_leans_to_the_picked_end() {
    let (end, z) = ([3.0, 0.0, 4.0], [0.6, 0.0, 0.8]);
    let mut r = run(TUBE, &["DirectionConstraint=None", "0,0,0", "2", "1"]);
    assert_eq!(r.s.axis_constraint(), None);
    let w = r.wires(end);
    assert!(rings(&w, [0.0; 3], 2.0, z) && rings(&w, end, 1.0, z));
    r.at(end);
    let (c, axis, _) = base(&r);
    assert!(same(c, [0.0; 3]) && same(axis, z));
    // Both ways along the leaning axis.
    let lines = ["DirectionConstraint=None", "BothSides", "0,0,0", "2", "1"];
    let mut r = run(TUBE, &lines);
    let w = r.wires(end);
    assert!(rings(&w, [-3.0, 0.0, -4.0], 2.0, z) && rings(&w, end, 1.0, z));
    r.at(end);
    let m = r.made();
    assert!(same(m.center, [-3.0, 0.0, -4.0]) && same(m.z, z));
}

fn walls(r: &Run) -> (f64, f64) {
    match r.made().shape {
        Shape::Tube { outer, inner, .. } => (outer, inner),
        s => panic!("{s:?}"),
    }
}

#[test]
fn tube_diameter_counts_from_the_prompt_it_is_typed_at() {
    let mut r = run(TUBE, &["0,0,0", "Diameter"]);
    r.prompt("Diameter");
    assert!(ring(&r.wires([8.0, 0.0, 0.0])[0], [0.0; 3], 4.0, UP));
    r.at([8.0, 0.0, 0.0]);
    r.prompt("Diameter");
    assert!(rings(&r.wires([6.0, 0.0, 0.0]), [0.0; 3], 3.0, UP));
    r.at([6.0, 0.0, 0.0]);
    let w = r.wires([0.0, 0.0, 5.0]);
    assert!(rings(&w, [0.0; 3], 4.0, UP) && rings(&w, [0.0; 3], 3.0, UP));
    r.text("5");
    assert_eq!(walls(&r), (4.0, 3.0));
    // Only the second wall, and only the first.
    let r = run(TUBE, &["0,0,0", "4", "Diameter", "6", "5"]);
    assert_eq!(walls(&r), (4.0, 3.0));
    let r = run(TUBE, &["0,0,0", "Diameter", "8", "Radius", "3", "5"]);
    assert_eq!(walls(&r), (4.0, 3.0));
    // After a base made of points it still applies to the second wall.
    let r = run(TUBE, &["2Point", "-4,0,0", "4,0,0", "Diameter", "6", "5"]);
    assert_eq!(walls(&r), (4.0, 3.0));
}

#[test]
fn tube_sizes_are_settled_at_the_height() {
    let mut r = run(TUBE, &["0,0,0", "4", "3"]);
    r.text("Diameter");
    assert!(r.last.effect.is_none());
    assert!(
        r.last.message.contains("before the second radius"),
        "{}",
        r.last.message
    );
    r.text("5");
    assert_eq!(walls(&r), (4.0, 3.0), "the walls stay as they were given");
}

#[test]
fn torus_and_tube_bases_refuse_by_name() {
    for cmd in [RING, TUBE] {
        for (lines, why) in [
            (vec!["2Point", "1,0,0", "1,0,0"], "same point"),
            (vec!["3Point", "0,0,0", "1,0,0", "2,0,0"], "in a line"),
            (vec!["0,0,0", "2Point"], "before the first point"),
        ] {
            let r = run(cmd, &lines);
            assert!(r.last.effect.is_none(), "{lines:?}");
            let m = &r.last.message;
            assert!(m.contains(why), "{lines:?}: {m}");
        }
        // Half a base: nothing to show yet.
        let r = run(cmd, &["3Point", "2,0,0"]);
        assert!(r.s.dynamic_preview(Some([0.0, 2.0, 0.0])).is_none());
        for mode in ["Tangent", "AroundCurve", "FitPoints"] {
            let ctx = Context::default();
            let (s, _) = Session::new(cmd, 0, &ctx);
            let (_, r) = s.feed(1, 0, Input::Text(mode), &ctx).unwrap();
            let want = format!("the {mode} option is not implemented yet");
            assert!(r.message.contains(&want), "{}", r.message);
        }
    }
    let r = run(RING, &["2Point", "-2,0,0", "2,0,0", "3"]);
    assert!(r.last.message.contains("got major 2, minor 3"));
    let r = run(TUBE, &["2Point", "-2,0,0", "2,0,0", "2", "5"]);
    assert!(r.last.message.contains("same radius"), "{}", r.last.message);
}

#[test]
fn what_is_still_missing_says_so() {
    // Tube WallThickness is built (tests/tube_options.rs).
    {
        let option = "FixInnerDimension";
        let r = run(CommandId::Torus, &[option]);
        let want = format!("the {option} option is not implemented yet");
        assert!(r.last.message.contains(&want), "{}", r.last.message);
    }
}

#[test]
fn tube_wall_thickness_follows_the_first_wall_however_it_was_given() {
    let walls = |lines: &[&str]| match run(CommandId::Tube, lines).made().shape {
        Shape::Tube { outer, inner, .. } => (outer, inner),
        s => panic!("{s:?}"),
    };
    let t = "WallThickness=0.5";
    // A base from points: the second wall is another step than usual.
    assert_eq!(walls(&["2Point", "-2,0,0", "2,0,0", t, "5"]), (2.0, 1.5));
    let three = ["3Point", "2,0,0", "0,2,0", "-2,0,0", t, "5"];
    let (outer, inner) = walls(&three);
    assert!(near(outer, 2.0) && near(inner, 1.5), "{outer} {inner}");
    // Diameters: the thickness stays a length.
    assert_eq!(walls(&["0,0,0", "Diameter", "4", t, "5"]), (2.0, 1.5));
    // `Diameter` after the first wall leaves that wall a radius.
    assert_eq!(walls(&["0,0,0", "4", "Diameter", t, "5"]), (4.0, 3.5));
    assert_eq!(walls(&["0,0,0", "4", "Diameter", "2", "5"]), (4.0, 1.0));
    // Before the second wall it only sets the value: the first size is still asked for.
    let r = run(CommandId::Tube, &["2Point", "-2,0,0", t]);
    r.prompt("End of diameter");
    // At the second wall of a 3Point base, and not at its third point.
    let r = run(CommandId::Tube, &["3Point", "2,0,0", "0,2,0", t]);
    r.prompt("Third point");
}

#[test]
fn another_option_at_the_second_wall_does_not_answer_it() {
    let mut r = run(CommandId::Tube, &["0,0,0", "4", "DirectionConstraint"]);
    r.text("None");
    r.prompt("Radius");
    assert_eq!(r.last.transition, Transition::Prompt, "{}", r.last.message);
}
