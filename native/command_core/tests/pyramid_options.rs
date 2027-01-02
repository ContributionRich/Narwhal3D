//! Issue #59: the bases of Pyramid and TruncatedPyramid (`Edge` with `Flip`, `Star`,
//! `Vertical`, `AroundCurve`), their `DirectionConstraint`, and Torus `FixInnerDimension`.
//! Expected values are worked by hand.
use narwhal_command_core::curvature::CurvatureTarget;
use narwhal_command_core::engine::{CommandId, Input, Payload, Reply, Session, Transition};
use narwhal_command_core::primitives::{PrimitiveRequest, Shape, Supplied, Wanted};
use narwhal_command_core::protocol::{CPlane, Context};

type P3 = [f64; 3];
const UP: P3 = [0.0, 0.0, 1.0];
const PYRAMID: CommandId = CommandId::Pyramid;
const CUT: CommandId = CommandId::TruncatedPyramid;
/// The sine of 60 degrees, and the golden ratio.
const S60: f64 = 0.866_025_403_784_438_6;
const PHI: f64 = 1.618_033_988_749_895;

struct Run {
    s: Session,
    last: Reply,
    n: u64,
    plane: CPlane,
}

fn on(plane: CPlane, cmd: CommandId, lines: &[&str]) -> Run {
    let ctx = Context {
        cplane: plane,
        ..Context::default()
    };
    let (s, last) = Session::new(cmd, 0, &ctx);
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

fn run(cmd: CommandId, lines: &[&str]) -> Run {
    on(Context::default().cplane, cmd, lines)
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

    fn stays(&self, message: &str) {
        assert_eq!(self.last.transition, Transition::Prompt);
        assert_eq!(self.last.message, message);
    }

    /// The corners and faces of the solid, checked to be closed, flat and wound outward.
    fn solid(&self) -> Vec<P3> {
        let Shape::Polyhedron {
            vertices, faces, ..
        } = self.made().shape
        else {
            panic!("not a polyhedron")
        };
        let at = |i: u32| vertices[i as usize - 1];
        let mut sides = std::collections::HashMap::new();
        for f in &faces {
            let normal = area(&f.iter().map(|i| at(*i)).collect::<Vec<_>>());
            for (k, i) in f.iter().enumerate() {
                assert!(dot(sub(at(*i), at(f[0])), normal).abs() < 1e-9, "flat");
                *sides.entry((*i, f[(k + 1) % f.len()])).or_insert(0) += 1;
            }
        }
        for ((a, b), n) in &sides {
            assert_eq!(*n, 1, "{a} {b}");
            assert!(sides.contains_key(&(*b, *a)), "closed at {a} {b}");
        }
        vertices
    }

    /// The volume inside the faces; negative if they face inward.
    fn volume(&self) -> f64 {
        let Shape::Polyhedron {
            vertices, faces, ..
        } = self.made().shape
        else {
            panic!("not a polyhedron")
        };
        let at = |i: u32| vertices[i as usize - 1];
        faces
            .iter()
            .map(|f| {
                let p: Vec<P3> = f.iter().map(|i| at(*i)).collect();
                dot(p[0], area(&p)) / 3.0
            })
            .sum()
    }
}

/// The area of a flat polygon along its normal.
fn area(p: &[P3]) -> P3 {
    let mut n = [0.0; 3];
    for k in 1..p.len() - 1 {
        let c = cross(sub(p[k], p[0]), sub(p[k + 1], p[0]));
        n = [0, 1, 2].map(|i| n[i] + c[i] / 2.0);
    }
    n
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn same(a: P3, b: P3) -> bool {
    (0..3).all(|k| near(a[k], b[k]))
}

fn all_same(a: &[P3], b: &[P3]) {
    assert_eq!(a.len(), b.len(), "{a:?}");
    for (k, (p, q)) in a.iter().zip(b).enumerate() {
        assert!(same(*p, *q), "{k}: {p:?} not {q:?}");
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [0, 1, 2].map(|k| a[k] - b[k])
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

fn line() -> CurvatureTarget {
    CurvatureTarget::NurbsCurve {
        order: 2,
        knots: vec![0.0, 10.0],
        cvs: vec![0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0],
        rational: false,
        closed: false,
    }
}

/// The prompts after each of `lines`.
fn prompts(cmd: CommandId, lines: &[&str]) -> Vec<String> {
    (0..=lines.len())
        .map(|n| run(cmd, &lines[..n]).last.prompt)
        .collect()
}

#[test]
fn every_step_lists_the_options_that_work_there() {
    let all = "NumSides=5  Inscribed  Circumscribed  Solid=Yes  DirectionConstraint=Vertical";
    assert_eq!(
        prompts(PYRAMID, &["0,0,0", "2,0,0"]),
        [
            format!("Center of inscribed pyramid ( {all}  Vertical  AroundCurve  Star  Edge ):"),
            format!("Corner of pyramid ( {all} ):"),
            format!("End of pyramid ( {all} ):"),
        ]
    );
    let few = "NumSides=5  Solid=Yes  DirectionConstraint=Vertical";
    assert_eq!(
        prompts(CUT, &["Star", "0,0,0", "2,0,0", "1", "3"])[1..],
        [
            format!("Center of star ( {few}  Vertical  AroundCurve ):"),
            format!("Corner of star ( {few} ):"),
            format!("Second star radius. Press Enter for automatic ( {few} ):"),
            format!("End of truncated pyramid ( {few} ):"),
            format!("Radius at top ( {few} ):"),
        ]
    );
    let edge = "NumSides=5  Flip=No  Solid=Yes  DirectionConstraint=Vertical";
    assert_eq!(
        prompts(PYRAMID, &["Edge", "0,0,0", "2,0,0"])[1..],
        [
            format!("Start of edge ( {edge}  Vertical ):"),
            format!("End of edge ( {edge} ):"),
            format!("End of pyramid ( {edge} ):"),
        ]
    );
    let r = run(PYRAMID, &["Circumscribed", "Vertical"]);
    let want = format!("Center of circumscribed pyramid ( {all}  Star  Edge ):");
    assert_eq!(r.last.prompt, want);
    let r = run(PYRAMID, &["Vertical", "Star"]);
    assert_eq!(r.last.prompt, format!("Center of star ( {few} ):"));
}

#[test]
fn edge_gives_one_side_of_the_base() {
    let r = run(PYRAMID, &["NumSides=4", "Edge", "1,1,0", "3,1,0", "3"]);
    all_same(
        &r.solid(),
        &[
            [1.0, 1.0, 0.0],
            [3.0, 1.0, 0.0],
            [3.0, 3.0, 0.0],
            [1.0, 3.0, 0.0],
            [2.0, 2.0, 3.0],
        ],
    );
    assert!(near(r.volume(), 4.0), "{}", r.volume());
    // Flip puts it on the other side of the edge, also when it is typed at the end.
    for at in [2, 4] {
        let mut lines = vec!["NumSides=4", "Edge", "1,1,0", "3,1,0", "3"];
        lines.insert(at, "Flip=Yes");
        let r = run(PYRAMID, &lines);
        all_same(
            &r.solid(),
            &[
                [3.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, -1.0, 0.0],
                [3.0, -1.0, 0.0],
                [2.0, 0.0, 3.0],
            ],
        );
    }
    // A triangle, and the height of a pick above the plane does not count.
    let r = run(PYRAMID, &["NumSides=3", "Edge", "0,0,0", "2,0,5", "3"]);
    let apex = [1.0, 2.0 * S60 / 3.0, 3.0];
    all_same(
        &r.solid(),
        &[[0.0; 3], [2.0, 0.0, 0.0], [1.0, 2.0 * S60, 0.0], apex],
    );
    // The top of a truncated one is measured to its corners.
    let r = run(CUT, &["NumSides=6", "Edge", "0,0,0", "2,0,0", "3", "1"]);
    let v = r.solid();
    let top = [1.0, 2.0 * S60, 3.0];
    for p in &v[6..] {
        assert!(near(dot(sub(*p, top), sub(*p, top)), 1.0), "{p:?}");
    }
}

#[test]
fn star_alternates_two_radii() {
    let r = run(PYRAMID, &["NumSides=4", "Star", "0,0,0", "2,0,0", "1", "3"]);
    let d = 0.5f64.sqrt();
    all_same(
        &r.solid(),
        &[
            [2.0, 0.0, 0.0],
            [d, d, 0.0],
            [0.0, 2.0, 0.0],
            [-d, d, 0.0],
            [-2.0, 0.0, 0.0],
            [-d, -d, 0.0],
            [0.0, -2.0, 0.0],
            [d, -d, 0.0],
            [0.0, 0.0, 3.0],
        ],
    );
    // Eight triangles of 2 * 1 * sin(45) / 2 each.
    assert!(near(r.volume(), 8.0 * d), "{}", r.volume());
    // Enter takes the pentagram's radius, the outer one over the square of the golden ratio.
    let r = run(PYRAMID, &["Star", "0,0,0", "0,2,0", "", "3"]);
    let v = r.solid();
    assert!(same(v[0], [0.0, 2.0, 0.0]));
    let inner = dot(v[1], v[1]).sqrt();
    assert!(near(inner, 2.0 / (PHI * PHI)), "{inner}");
    // A locked radius, and a picked second one.
    let mut r = run(PYRAMID, &["NumSides=4", "Star", "1,0,0", "2"]);
    r.at([1.0, 9.0, 0.0]);
    r.at([1.0, 0.5, 0.0]);
    r.text("3");
    let v = r.solid();
    assert!(same(v[0], [1.0, 2.0, 0.0]), "{:?}", v[0]);
    assert!(same(v[1], [1.0 - 0.5 * d, 0.5 * d, 0.0]), "{:?}", v[1]);
    // The top of a truncated one is the same star, smaller.
    let r = run(
        CUT,
        &["NumSides=4", "Star", "0,0,0", "2,0,0", "1", "3", "1"],
    );
    let v = r.solid();
    for k in 0..8 {
        let want = [v[k][0] / 2.0, v[k][1] / 2.0, 3.0];
        assert!(same(v[8 + k], want), "{k}");
    }
}

#[test]
fn a_star_says_what_it_cannot_do() {
    let r = run(PYRAMID, &["NumSides=4", "Star", "0,0,0", "2,0,0", ""]);
    r.stays("Pyramid: a star with fewer than 5 points has no automatic second radius");
    assert!(r.last.prompt.starts_with("Second star radius"));
    for v in ["0", "-1"] {
        let r = run(PYRAMID, &["Star", "0,0,0", "2,0,0", v]);
        assert_eq!(
            r.last.message,
            "Pyramid: the second star radius must be positive"
        );
        assert_eq!(r.last.transition, Transition::Cancelled);
    }
    let r = run(PYRAMID, &["Star", "Circumscribed"]);
    r.stays("Pyramid: Circumscribed is for a base from its centre and a corner, not for Star");
    let r = run(CUT, &["Edge", "Inscribed"]);
    r.stays("TruncatedPyramid: Inscribed is for a base from its centre and a corner, not for Edge");
    let r = run(PYRAMID, &["Star", "Flip"]);
    r.stays("Pyramid: Flip belongs to Edge -- choose Edge first");
}

#[test]
fn vertical_stands_the_base_upright() {
    // Towards +x: the base in the xz plane, the axis along -y.
    let r = run(PYRAMID, &["NumSides=4", "Vertical", "0,0,1", "2,0,7", "3"]);
    all_same(
        &r.solid(),
        &[
            [2.0, 0.0, 1.0],
            [0.0, 0.0, 3.0],
            [-2.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [0.0, -3.0, 1.0],
        ],
    );
    assert!(near(r.volume(), 8.0), "{}", r.volume());
    // A picked end counts on its own side.
    let mut r = run(PYRAMID, &["NumSides=4", "Vertical", "0,0,1", "2,0,1"]);
    r.at([0.0, 3.0, 1.0]);
    let v = r.solid();
    assert!(same(v[4], [0.0, 3.0, 1.0]), "{:?}", v[4]);
    assert!(near(r.volume(), 8.0), "{}", r.volume());
    // A locked radius and Enter: along the plane's own x axis.
    let r = run(PYRAMID, &["NumSides=4", "Vertical", "0,0,0", "2", "", "3"]);
    assert!(same(r.solid()[0], [2.0, 0.0, 0.0]));
    assert!(same(r.solid()[1], [0.0, 0.0, 2.0]));
    // With Edge the base stands on the edge; flipped it hangs from it.
    for (flip, z) in [("Flip=No", 2.0), ("Flip=Yes", -2.0)] {
        let lines = [
            "NumSides=4",
            "Vertical",
            "Edge",
            flip,
            "0,0,0",
            "2,0,0",
            "3",
        ];
        let v = run(PYRAMID, &lines).solid();
        assert!(near(v[2][2], z) && near(v[3][2], z), "{v:?}");
        assert!(same(v[4], [1.0, -3.0, z / 2.0]), "{:?}", v[4]);
    }
    // Star, in the order the other way round.
    let lines = ["NumSides=4", "Star", "Vertical", "0,0,0", "2,0,0", "1", "3"];
    let v = run(PYRAMID, &lines).solid();
    assert!(same(v[2], [0.0, 0.0, 2.0]), "{:?}", v[2]);
}

#[test]
fn around_curve_lies_square_to_the_curve() {
    let mut r = run(PYRAMID, &["NumSides=4", "AroundCurve", "Line1"]);
    assert_eq!(r.s.primitive_wanted(), Some(Wanted::Curve("Line1".into())));
    r.supply(Supplied::Curve(Some(line())));
    assert!(r
        .last
        .prompt
        .starts_with("Center of inscribed pyramid on curve ("));
    r.at([4.0, 1.0, 0.0]);
    assert!(r.last.prompt.starts_with("Corner of pyramid ("));
    r.at([9.0, 2.0, 0.0]);
    assert_eq!(
        r.s.axis_constraint(),
        Some(([4.0, 0.0, 0.0], [1.0, 0.0, 0.0]))
    );
    r.text("3");
    all_same(
        &r.solid(),
        &[
            [4.0, 2.0, 0.0],
            [4.0, 0.0, 2.0],
            [4.0, -2.0, 0.0],
            [4.0, 0.0, -2.0],
            [7.0, 0.0, 0.0],
        ],
    );
    // Star around a curve, with a locked radius and no corner.
    let mut r = run(CUT, &["NumSides=4", "Star", "AroundCurve", "Line1"]);
    r.supply(Supplied::Curve(Some(line())));
    assert!(r.last.prompt.starts_with("Center of star on curve ("));
    r.at([4.0, 1.0, 0.0]);
    for l in ["2", "", "1", "3", "1"] {
        r.text(l);
    }
    for (k, p) in r.solid().iter().enumerate() {
        assert!(near(p[0], if k < 8 { 4.0 } else { 7.0 }), "{k}: {p:?}");
    }
    // What is no curve, and a corner on it.
    let mut r = run(PYRAMID, &["AroundCurve", "Box1"]);
    r.supply(Supplied::Curve(None));
    r.at([4.0, 1.0, 0.0]);
    assert_eq!(r.last.message, "Pyramid: 'Box1' is not a curve");
    let mut r = run(PYRAMID, &["AroundCurve", "Line1"]);
    r.supply(Supplied::Curve(Some(line())));
    r.at([4.0, 1.0, 0.0]);
    r.at([9.0, 0.0, 0.0]);
    assert_eq!(
        r.last.message,
        "Pyramid: the corner lies on the axis of the base"
    );
}

#[test]
fn a_preselected_curve_answers_the_first_step() {
    let names = ["Line1".to_owned()];
    let ctx = Context {
        selection: &names,
        ..Context::default()
    };
    let (s, _) = Session::new(PYRAMID, 0, &Context::default());
    let s = s.enable_primitive_modes();
    let (s, _) = s.feed(1, 0, Input::Text("AroundCurve"), &ctx).unwrap();
    assert_eq!(s.primitive_wanted(), Some(Wanted::Curve("Line1".into())));
}

#[test]
fn modes_are_settled_by_the_first_pick_and_fit_together() {
    let r = run(PYRAMID, &["0,0,0", "Star"]);
    r.stays("Pyramid: Star is chosen before the first point");
    for lines in [["Edge", "AroundCurve"], ["AroundCurve", "Edge"]] {
        let r = run(PYRAMID, &lines);
        r.stays("Pyramid: AroundCurve places the centre of the base, and Edge has none to place");
    }
    // The last one typed counts.
    let r = run(PYRAMID, &["Edge", "Star"]);
    assert!(r.last.prompt.starts_with("Center of star ("));
    for (lines, why) in [
        (
            vec!["Edge", "1,0,0", "1,0,4"],
            "same point in the construction",
        ),
        (vec!["Star", "1,0,0", "1,0,4"], "on the axis"),
        (vec!["Vertical", "1,0,0", "1,0,4"], "on the axis"),
    ] {
        let r = run(PYRAMID, &lines);
        assert_eq!(r.last.transition, Transition::Cancelled, "{lines:?}");
        assert!(r.last.message.contains(why), "{}", r.last.message);
    }
}

#[test]
fn direction_constraint_none_leans_to_the_picked_end() {
    let r = run(
        PYRAMID,
        &[
            "NumSides=4",
            "DirectionConstraint=None",
            "0,0,0",
            "0,2,0",
            "3,0,4",
        ],
    );
    assert_eq!(r.s.axis_constraint(), None);
    let v = r.solid();
    assert!(same(v[4], [3.0, 0.0, 4.0]), "{:?}", v[4]);
    for p in &v[..4] {
        assert!(near(dot(*p, [0.6, 0.0, 0.8]), 0.0), "square to the axis");
        assert!(near(dot(*p, *p), 4.0), "{p:?}");
    }
    assert!(same(v[0], [0.0, 2.0, 0.0]), "{:?}", v[0]);
    assert!(near(r.volume(), 8.0 * 5.0 / 3.0), "{}", r.volume());
    // Below the base too, and a typed height stays on the axis.
    let lines = ["NumSides=4", "DirectionConstraint=None", "0,0,0", "2,0,0"];
    let mut r = run(CUT, &lines);
    r.at([0.0, 0.0, -3.0]);
    r.text("1");
    assert!(near(r.solid()[4][2], -3.0));
    assert!(r.volume() > 0.0);
    let mut r = run(PYRAMID, &lines);
    r.text("3");
    assert!(same(r.solid()[4], [0.0, 0.0, 3.0]));
    // Edge turns about the middle of its base.
    let mut r = run(
        PYRAMID,
        &[
            "NumSides=4",
            "Edge",
            "DirectionConstraint=None",
            "0,0,0",
            "2,0,0",
        ],
    );
    r.at([4.0, 1.0, 4.0]);
    assert!(same(r.solid()[4], [4.0, 1.0, 4.0]));
    assert!(near(r.volume(), 4.0 * 5.0 / 3.0), "{}", r.volume());
}

#[test]
fn a_picked_end_rides_the_axis_to_either_side() {
    for (cmd, lines) in [
        (PYRAMID, vec!["NumSides=4", "1,2,0", "3,2,0"]),
        (CUT, vec!["NumSides=4", "Edge", "0,1,0", "2,1,0"]),
    ] {
        let mut r = run(cmd, &lines);
        assert_eq!(
            r.s.axis_constraint(),
            Some(([1.0, 2.0, 0.0], UP)),
            "{cmd:?}"
        );
        r.at([1.0, 2.0, -3.0]);
        if cmd == CUT {
            assert_eq!(r.s.axis_constraint(), None);
            r.text("1");
        }
        let v = r.solid();
        assert!(near(v[4][2], -3.0), "{v:?}");
        assert!(r.volume() > 0.0);
    }
    let r = run(PYRAMID, &["0,0,0"]);
    assert_eq!(r.s.axis_constraint(), None);
}

/// Each wire is an edge of the solid that the click makes.
#[test]
fn previews_show_what_a_click_would_make() {
    for (cmd, lines, at, rest) in [
        (
            PYRAMID,
            vec!["Star", "0,0,0", "2,0,0", "1"],
            [0.0, 0.0, 3.0],
            None,
        ),
        (
            PYRAMID,
            vec!["Star", "0,0,0", "2,0,0", "1"],
            [0.0, 0.0, -3.0],
            None,
        ),
        (
            PYRAMID,
            vec!["Edge", "0,0,0", "2,0,0"],
            [1.0, 1.0, 3.0],
            None,
        ),
        (
            PYRAMID,
            vec!["Edge", "Flip", "0,0,0", "2,0,0"],
            [1.0, 1.0, 3.0],
            None,
        ),
        (
            PYRAMID,
            vec!["Vertical", "0,0,0", "2,0,0"],
            [0.0, 4.0, 0.0],
            None,
        ),
        (
            PYRAMID,
            vec!["DirectionConstraint=None", "0,0,0", "2,0,0"],
            [3.0, 0.0, 4.0],
            None,
        ),
        (CUT, vec!["0,0,0", "2,0,0", "3"], [1.5, 0.0, 3.0], None),
        (
            CUT,
            vec!["Star", "0,0,0", "2,0,0", "", "3"],
            [1.5, 0.0, 3.0],
            None,
        ),
        // The base alone, before the rest is typed.
        (
            PYRAMID,
            vec!["Edge", "0,0,0"],
            [2.0, 1.0, 0.0],
            Some(vec!["3"]),
        ),
        (
            PYRAMID,
            vec!["Star", "0,0,0"],
            [2.0, 1.0, 0.0],
            Some(vec!["", "3"]),
        ),
        (
            PYRAMID,
            vec!["Star", "0,0,0", "3"],
            [2.0, 1.0, 0.0],
            Some(vec!["", "3"]),
        ),
        (
            PYRAMID,
            vec!["Star", "0,0,0", "3,0,0"],
            [2.0, 1.0, 0.0],
            Some(vec!["3"]),
        ),
        (CUT, vec!["0,0,0"], [2.0, 1.0, 0.0], Some(vec!["3", "1"])),
    ] {
        let mut r = run(cmd, &lines);
        let wires = r.wires(at);
        let base_only = rest.is_some();
        r.at(at);
        for l in rest.unwrap_or_default() {
            r.text(l);
        }
        let v = r.solid();
        let corner = |p: &P3| v.iter().any(|q| same(*p, *q));
        for p in wires.iter().flatten() {
            assert!(corner(p), "{lines:?}: {p:?} not in {v:?}");
        }
        let ring = if cmd == CUT { v.len() / 2 } else { v.len() - 1 };
        assert_eq!(wires[0].len(), ring + 1, "{lines:?}: the base, closed");
        let want = match (base_only, cmd == CUT) {
            (true, _) => 1,
            (_, true) => 2 + ring,
            _ => 1 + ring,
        };
        assert_eq!(wires.len(), want, "{lines:?}");
    }
    // A truncated one shows its base and axis until the top has a size.
    let r = run(CUT, &["0,0,0", "2,0,0"]);
    let w = r.wires([0.0, 0.0, 3.0]);
    assert_eq!(w.len(), 2);
    assert_eq!(w[1], vec![[0.0; 3], [0.0, 0.0, 3.0]]);
}

#[test]
fn solid_no_leaves_the_base_open() {
    let r = run(PYRAMID, &["Solid=No", "Star", "0,0,0", "2,0,0", "1", "3"]);
    let Shape::Polyhedron { faces, open, .. } = r.made().shape else {
        panic!()
    };
    assert!(open);
    assert_eq!(faces.len(), 10);
}

#[test]
fn torus_fix_inner_dimension_keeps_the_hole() {
    let sizes = |r: &Run| match r.made().shape {
        Shape::Torus { major, minor } => (major, minor),
        s => panic!("{s:?}"),
    };
    const TORUS: CommandId = CommandId::Torus;
    let yes = "FixInnerDimension=Yes";
    // The first radius is that of the hole, the second the outer one, as in MeshTorus.
    assert_eq!(sizes(&run(TORUS, &[yes, "0,0,0", "4", "6"])), (5.0, 1.0));
    assert_eq!(sizes(&run(TORUS, &["0,0,0", "4", yes, "6"])), (5.0, 1.0));
    let r = run(TORUS, &[yes, "0,0,0", "Diameter", "8", "12"]);
    assert_eq!(sizes(&r), (5.0, 1.0));
    let r = run(TORUS, &["FixInnerDimension=No", "0,0,0", "4", "1"]);
    assert_eq!(sizes(&r), (4.0, 1.0));
    for (lines, start) in [
        (vec![yes, "0,0,0"], "Inner radius ("),
        (vec![yes, "0,0,0", "4"], "Outer radius ("),
        (vec![yes, "0,0,0", "Diameter"], "Inner diameter ("),
        (
            vec![yes, "3Point", "4,0,0", "0,4,0", "-4,0,0"],
            "Outer radius (",
        ),
        (vec!["0,0,0", "4"], "Second radius ("),
    ] {
        let p = run(TORUS, &lines).last.prompt;
        assert!(p.starts_with(start), "{lines:?}: {p}");
    }
    for lines in [[yes, "0,0,0", "4", "4"], [yes, "0,0,0", "4", "3"]] {
        let r = run(TORUS, &lines);
        assert!(r.last.effect.is_none());
        let m = &r.last.message;
        assert!(
            m.starts_with("Torus: the outer radius must be larger"),
            "{m}"
        );
    }
    // A hole from points; a pick counts by its distance from the axis, also in the preview.
    let mut r = run(TORUS, &[yes, "2Point", "-4,0,0", "4,0,0"]);
    let wires = r.wires([6.0, 0.0, 3.0]);
    let far = |k: usize| wires.iter().flatten().map(|p| p[k]).fold(0.0, f64::max);
    assert!(
        near(far(0), 6.0) && near(far(2), 1.0),
        "{} {}",
        far(0),
        far(2)
    );
    assert!(r.wires([3.0, 0.0, 0.0]).is_empty());
    r.at([6.0, 0.0, 3.0]);
    assert_eq!(sizes(&r), (5.0, 1.0));
}

#[test]
fn a_front_view_uses_its_own_plane() {
    let front = CPlane {
        origin: [0.0; 3],
        x: [1.0, 0.0, 0.0],
        y: UP,
        z: [0.0, -1.0, 0.0],
    };
    let r = on(
        front,
        PYRAMID,
        &["NumSides=4", "Edge", "0,0,0", "2,0,0", "3"],
    );
    let v = r.solid();
    assert!(same(v[2], [2.0, 0.0, 2.0]), "{v:?}");
    assert!(same(v[4], [1.0, -3.0, 1.0]), "{v:?}");
}

#[test]
fn without_a_host_around_curve_is_refused_by_name() {
    let ctx = Context::default();
    let (s, _) = Session::new(PYRAMID, 0, &ctx);
    let (s, r) = s.feed(1, 0, Input::Text("AroundCurve"), &ctx).unwrap();
    let want = "Pyramid: the AroundCurve option is not implemented yet";
    assert_eq!(r.message, want);
    assert_eq!(s.primitive_wanted(), None);
}
