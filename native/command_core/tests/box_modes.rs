//! The Box modes (#221): Diagonal, Cube, 3Point, EdgeMidpoint, Vertical and Center.
//!
//! Every expected box is written by hand as its eight corners, in world coordinates.
use narwhal_command_core::engine::{CommandId, EffectKind, Input, Reply, Session, Transition};
use narwhal_command_core::protocol::{CPlane, Context};

const TOL: f64 = 1e-12;
type P3 = [f64; 3];

/// x = +y world, y = +z world, z = +x world, away from the origin.
const SIDE: CPlane = CPlane {
    origin: [5.0, 1.0, 2.0],
    x: [0.0, 1.0, 0.0],
    y: [0.0, 0.0, 1.0],
    z: [1.0, 0.0, 0.0],
};

struct Drive {
    session: Session,
    request: u64,
    plane: CPlane,
    last: Reply,
}

impl Drive {
    fn new(plane: CPlane) -> Self {
        let (session, last) = Session::new(CommandId::Box, 0, &context(plane));
        Self {
            session,
            request: 0,
            plane,
            last,
        }
    }

    fn input(&mut self, input: Input) -> &Reply {
        self.request += 1;
        let (next, reply) = self
            .session
            .feed(self.request, 0, input, &context(self.plane))
            .unwrap();
        self.session = next;
        self.last = reply;
        &self.last
    }

    fn lines(&mut self, lines: &[&str]) -> &Reply {
        for line in lines {
            self.input(Input::Text(line));
        }
        &self.last
    }

    /// The eight corners of the pending box.
    fn solid(&self) -> Vec<P3> {
        let r = &self.last;
        assert_eq!(r.transition, Transition::Effect, "{}", r.message);
        let effect = r.effect.as_ref().unwrap();
        assert_eq!(effect.kind(), EffectKind::CreateBox);
        let p = self.session.effect_points(r.request, effect.id).unwrap();
        let (a, b, height, x, y, z) = (p[0], p[1], p[2][0], p[4], p[5], p[6]);
        let dot = |u: P3, v: P3| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
        let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        assert!(height > 0.0, "{height}");
        for (u, v, want) in [
            (x, x, 1.0),
            (y, y, 1.0),
            (z, z, 1.0),
            (x, y, 0.0),
            (y, z, 0.0),
            (z, x, 0.0),
            (d, z, 0.0),
        ] {
            assert!((dot(u, v) - want).abs() < TOL, "frame {p:?}");
        }
        let cross = [
            x[1] * y[2] - x[2] * y[1],
            x[2] * y[0] - x[0] * y[2],
            x[0] * y[1] - x[1] * y[0],
        ];
        assert!((dot(cross, z) - 1.0).abs() < TOL, "right-handed {p:?}");
        let mut out = Vec::new();
        for u in [0.0, dot(d, x)] {
            for v in [0.0, dot(d, y)] {
                for w in [0.0, height] {
                    out.push([0, 1, 2].map(|k| a[k] + u * x[k] + v * y[k] + w * z[k]));
                }
            }
        }
        out
    }

    fn wires(&self, cursor: P3) -> Vec<Vec<P3>> {
        self.session.dynamic_preview(Some(cursor)).unwrap()
    }
}

fn context(cplane: CPlane) -> Context<'static> {
    Context {
        cplane,
        model_unit: "Millimeters",
        selection: &[],
    }
}

fn same_points(got: &[P3], want: &[P3]) {
    let has = |set: &[P3], p: &P3| {
        set.iter()
            .any(|q| (0..3).all(|k| (p[k] - q[k]).abs() < 1e-9))
    };
    assert!(
        got.iter().all(|p| has(want, p)) && want.iter().all(|p| has(got, p)),
        "got {got:?}\nwant {want:?}"
    );
}

/// The corners of a box given its base and the vector to the other base.
fn prism(base: [P3; 4], up: P3) -> Vec<P3> {
    base.iter()
        .flat_map(|p| [*p, [p[0] + up[0], p[1] + up[1], p[2] + up[2]]])
        .collect()
}

fn rect(x: [f64; 2], y: [f64; 2], z: f64) -> [P3; 4] {
    [
        [x[0], y[0], z],
        [x[1], y[0], z],
        [x[1], y[1], z],
        [x[0], y[1], z],
    ]
}

const MODES: [&str; 6] = [
    "Diagonal",
    "Cube",
    "3Point",
    "EdgeMidpoint",
    "Vertical",
    "Center",
];

#[test]
fn the_options_are_offered_only_before_the_first_point() {
    let all = "( Diagonal  Cube  3Point  EdgeMidpoint  Vertical  Center ):";
    let mut d = Drive::new(CPlane::WORLD_TOP);
    assert_eq!(d.last.prompt, format!("First corner of base {all}"));
    // The last mode chosen before the first point is the one that counts.
    for (mode, prompt) in [
        ("Diagonal", "First corner"),
        ("Cube", "First corner"),
        ("3Point", "Corner 1"),
        ("EdgeMidpoint", "Midpoint of first edge"),
        ("Vertical", "Start of edge"),
        ("Center", "Center of base"),
    ] {
        assert_eq!(d.lines(&[mode]).prompt, format!("{prompt} {all}"));
    }
    assert_eq!(d.lines(&["0,0,0"]).prompt, "Corner:");
    let r = d.lines(&["Vertical"]);
    assert_eq!(
        (r.message.as_str(), r.prompt.as_str()),
        ("Box: Vertical is chosen before the first point", "Corner:")
    );
    assert_eq!(
        d.lines(&["2,1,0"]).prompt,
        "Height. Press Enter to use width:"
    );
    assert_eq!(
        d.lines(&["Center"]).message,
        "Box: Center is chosen before the first point"
    );
    d.lines(&["5"]);
    same_points(
        &d.solid(),
        &prism(rect([-2.0, 2.0], [-1.0, 1.0], 0.0), [0.0, 0.0, 5.0]),
    );

    // So does every other pair of modes.
    for mode in MODES {
        for late in MODES {
            let mut d = Drive::new(CPlane::WORLD_TOP);
            let prompt = d.lines(&[mode, "0,0,0"]).prompt.clone();
            let r = d.lines(&[late]);
            assert_eq!(
                (r.message.clone(), &r.prompt),
                (
                    format!("Box: {late} is chosen before the first point"),
                    &prompt
                ),
                "{mode}"
            );
        }
    }

    // The default corners refuse a late mode too, and carry on.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    let r = d.lines(&["0,0,0", "Diagonal"]);
    assert_eq!(
        (r.message.as_str(), r.prompt.as_str()),
        (
            "Box: Diagonal is chosen before the first point",
            "Other corner of base or length:"
        )
    );
    d.lines(&["3", "2", "1"]);
    same_points(
        &d.solid(),
        &prism(rect([0.0, 3.0], [0.0, 2.0], 0.0), [0.0, 0.0, 1.0]),
    );
}

#[test]
fn center_is_symmetric_about_its_first_point() {
    let mut d = Drive::new(CPlane::WORLD_TOP);
    // The corner's elevation does not count; Enter repeats the width (6), not the length.
    d.lines(&["Center", "1,2,3", "3,5,9", ""]);
    same_points(
        &d.solid(),
        &prism(rect([-1.0, 3.0], [-1.0, 5.0], 3.0), [0.0, 0.0, 6.0]),
    );
    // In another CPlane typed points are CPlane coordinates.
    let mut d = Drive::new(SIDE);
    d.lines(&["Center", "0,0,0", "1,2,0", "4"]);
    same_points(
        &d.solid(),
        &prism(
            [
                [5.0, 0.0, 0.0],
                [5.0, 2.0, 0.0],
                [5.0, 2.0, 4.0],
                [5.0, 0.0, 4.0],
            ],
            [4.0, 0.0, 0.0],
        ),
    );
}

#[test]
fn three_point_turns_the_base_and_keeps_the_first_corners_elevation() {
    // Edge (4,3), 5 long; the third point is 10 to its left, so the width is 10.
    for (side, across) in [("-6,8,0", [-6.0, 8.0]), ("6,-8,7", [6.0, -8.0])] {
        let mut d = Drive::new(CPlane::WORLD_TOP);
        d.lines(&["3Point", "0,0,2", "4,3,2", side, ""]);
        let [u, v] = across;
        same_points(
            &d.solid(),
            &prism(
                [
                    [0.0, 0.0, 2.0],
                    [4.0, 3.0, 2.0],
                    [4.0 + u, 3.0 + v, 2.0],
                    [u, v, 2.0],
                ],
                [0.0, 0.0, 10.0],
            ),
        );
    }
}

#[test]
fn edge_midpoint_mirrors_the_picked_end() {
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["EdgeMidpoint", "1,1,1", "4,1,1", "9,3,1", "7"]);
    same_points(
        &d.solid(),
        &prism(rect([-2.0, 4.0], [1.0, 3.0], 1.0), [0.0, 0.0, 7.0]),
    );
}

#[test]
fn vertical_stands_on_its_edge_and_grows_to_either_side() {
    let base = |top: f64| {
        [
            [1.0, 1.0, 0.0],
            [5.0, 1.0, 0.0],
            [5.0, 1.0, top],
            [1.0, 1.0, top],
        ]
    };
    let start = ["Vertical", "1,1,0", "5,1,0"];
    // Typed: up and to the left of the edge; negative: down and to the right.
    for (height, depth) in [("3", "2"), ("3", "-2"), ("-3", "2"), ("-3", "-2")] {
        let mut d = Drive::new(CPlane::WORLD_TOP);
        d.lines(&start);
        d.lines(&[height, depth]);
        let number = |s: &str| s.parse::<f64>().unwrap();
        same_points(
            &d.solid(),
            &prism(base(number(height)), [0.0, number(depth), 0.0]),
        );
    }
    // Enter repeats the width of the edge, both times.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&start);
    d.lines(&["", ""]);
    same_points(&d.solid(), &prism(base(4.0), [0.0, 4.0, 0.0]));
    // An edge end at another elevation is projected into the CPlane, for Enter as well.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["Vertical", "1,1,0", "5,1,3", "", ""]);
    same_points(&d.solid(), &prism(base(4.0), [0.0, 4.0, 0.0]));
    // Picks: the height below the edge, then the side of the edge the point is on.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&start);
    d.input(Input::Point([5.0, 1.0, -2.0]));
    d.input(Input::Point([9.0, -5.0, 0.0]));
    same_points(&d.solid(), &prism(base(-2.0), [0.0, -6.0, 0.0]));
    // A typed number or Enter takes the side the cursor is on.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&start);
    d.input(Input::TextWithCursor("3", [5.0, 1.0, -1.0]));
    d.input(Input::TextWithCursor("", [5.0, -9.0, 0.0]));
    same_points(&d.solid(), &prism(base(-3.0), [0.0, -4.0, 0.0]));
}

#[test]
fn diagonal_takes_two_opposite_corners_and_no_height() {
    let want = prism(rect([1.0, 4.0], [2.0, 7.0], 3.0), [0.0, 0.0, 6.0]);
    for picks in [
        ["1,2,3", "4,7,9"],
        ["4,7,9", "1,2,3"],
        ["4,2,9", "1,7,3"],
        ["1,7,3", "4,2,9"],
    ] {
        let mut d = Drive::new(CPlane::WORLD_TOP);
        d.lines(&["Diagonal", picks[0], picks[1]]);
        same_points(&d.solid(), &want);
    }
    let mut d = Drive::new(SIDE);
    d.lines(&["Diagonal", "0,0,0", "1,2,-3"]);
    same_points(
        &d.solid(),
        &prism(rect([2.0, 5.0], [1.0, 2.0], 2.0), [0.0, 0.0, 2.0]),
    );
}

#[test]
fn cube_makes_six_square_faces_from_the_diagonal_corners() {
    // The largest extent is the edge; every axis keeps the pick's side.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["Cube", "0,0,0", "3,1,2"]);
    same_points(
        &d.solid(),
        &prism(rect([0.0, 3.0], [0.0, 3.0], 0.0), [0.0, 0.0, 3.0]),
    );
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["Cube", "1,1,1", "-1,0,-3"]);
    same_points(
        &d.solid(),
        &prism(rect([-3.0, 1.0], [-3.0, 1.0], -3.0), [0.0, 0.0, 4.0]),
    );
    // Two corners on the CPlane: the cube stands on it (a zero side grows along +).
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["Cube", "0,0,0", "-2,1,0"]);
    same_points(
        &d.solid(),
        &prism(rect([-2.0, 0.0], [0.0, 2.0], 0.0), [0.0, 0.0, 2.0]),
    );
    // Diagonal after Cube is a plain box again.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["Cube", "Diagonal", "0,0,0", "3,1,2"]);
    same_points(
        &d.solid(),
        &prism(rect([0.0, 3.0], [0.0, 1.0], 0.0), [0.0, 0.0, 2.0]),
    );
}

#[test]
fn a_flat_or_empty_answer_is_asked_for_again() {
    let edge = "Box: the edge must have a length in the construction plane";
    let area = "Box: the centre and the corner must differ in both directions -- that rectangle would have no area";
    let flat = "Box: the two corners must differ in all three directions";
    /// (mode, good answers, bad answer, message, good answers that finish the box)
    type Case<'a> = (&'a str, &'a [&'a str], &'a str, &'a str, &'a [&'a str]);
    let cases: [Case; 9] = [
        ("Center", &["0,0,0"], "3,0,0", area, &["3,1,0", "2"]),
        ("Diagonal", &["0,0,0"], "3,4,0", flat, &["3,1,2"]),
        ("Diagonal", &["0,0,0"], "3,0,4", flat, &["3,1,2"]),
        (
            "3Point",
            &["0,0,0"],
            "0,0,5",
            edge,
            &["3,0,0", "0,1,0", "2"],
        ),
        (
            "EdgeMidpoint",
            &["0,0,0"],
            "0,0,0",
            edge,
            &["3,0,0", "0,1,0", "2"],
        ),
        ("Vertical", &["0,0,0"], "0,0,4", edge, &["3,0,0", "1", "2"]),
        (
            "Vertical",
            &["0,0,0", "3,0,0"],
            "0",
            "Box: the edge and the height must not be zero",
            &["1", "2"],
        ),
        (
            "Vertical",
            &["0,0,0", "3,0,0", "1"],
            "0",
            "Box: the height must not be zero",
            &["2"],
        ),
        (
            "EdgeMidpoint",
            &["0,0,0", "3,0,0"],
            "9,0,0",
            "Box: EdgeMidpoint: the side point lies on the edge line",
            &["0,1,0", "2"],
        ),
    ];
    for (mode, good, bad, message, rest) in cases {
        let mut d = Drive::new(CPlane::WORLD_TOP);
        d.lines(&[mode]);
        let prompt = d.lines(good).prompt.clone();
        let r = d.lines(&[bad]);
        assert_eq!(
            (r.transition, r.message.as_str(), &r.prompt),
            (Transition::Prompt, message, &prompt),
            "{mode} {bad}"
        );
        d.lines(rest);
        assert_eq!(d.solid().len(), 8, "{mode} {bad}");
    }
    let mut d = Drive::new(CPlane::WORLD_TOP);
    let r = d.lines(&["3Point", "0,0,0", "3,0,0", "9,0,0"]);
    assert!(
        r.message
            .starts_with("Box: 3Point rectangle: the third point lies on the line"),
        "{}",
        r.message
    );
}

#[test]
fn escape_and_enter_cancel_and_a_height_must_be_positive() {
    for mode in MODES {
        let picks = ["0,0,0", "3,1,0", "1,4,0"];
        for n in 0..picks.len() {
            for cancel in [Input::Cancel, Input::Enter] {
                let mut d = Drive::new(CPlane::WORLD_TOP);
                // Two corners already commit a Cube; nothing is left to cancel.
                if mode == "Cube" && n == 2 {
                    continue;
                }
                d.lines(&[mode]);
                d.lines(&picks[..n]);
                // Enter answers a height instead of cancelling.
                if cancel == Input::Enter && d.last.prompt.starts_with("Height") {
                    continue;
                }
                let r = d.input(cancel);
                assert_eq!(
                    (r.transition, r.message.as_str(), r.effect.is_none()),
                    (Transition::Cancelled, "Box cancelled", true),
                    "{mode} after {n}"
                );
            }
        }
    }
    for height in ["0", "-2"] {
        let mut d = Drive::new(CPlane::WORLD_TOP);
        let r = d.lines(&["Center", "0,0,0", "3,1,0", height]);
        assert_eq!(
            (r.transition, r.message.as_str()),
            (Transition::Cancelled, "Height must be positive")
        );
    }
}

#[test]
fn a_picked_height_is_the_distance_from_the_last_pick() {
    // As for the default corners. The last pick is not a corner of this base.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["EdgeMidpoint", "0,0,0", "3,0,0", "9,2,0"]);
    d.input(Input::Point([9.0, 2.0, 5.0]));
    same_points(
        &d.solid(),
        &prism(rect([-3.0, 3.0], [0.0, 2.0], 0.0), [0.0, 0.0, 5.0]),
    );
}

#[test]
fn a_height_pick_rides_the_axis_it_is_measured_along() {
    let up = [0.0, 0.0, 1.0];
    // (mode, picks, a point on the axis, its direction)
    let cases: [(&str, &[&str], P3, P3); 4] = [
        ("Center", &["0,0,0", "3,2,0"], [3.0, 2.0, 0.0], up),
        (
            "3Point",
            &["0,0,0", "4,3,0", "-6,8,0"],
            [-6.0, 8.0, 0.0],
            up,
        ),
        (
            "EdgeMidpoint",
            &["0,0,0", "3,0,0", "9,2,0"],
            [9.0, 2.0, 0.0],
            up,
        ),
        (
            "Vertical",
            &["1,1,0", "5,1,0", "3"],
            [5.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ),
    ];
    for (mode, picks, at, along) in cases {
        let mut d = Drive::new(CPlane::WORLD_TOP);
        d.lines(&[mode]);
        for pick in &picks[..2] {
            d.lines(&[pick]);
        }
        if mode == "Vertical" {
            assert_eq!(d.session.axis_constraint(), Some(([5.0, 1.0, 0.0], up)));
        }
        d.lines(&picks[2..]);
        assert_eq!(d.session.axis_constraint(), Some((at, along)), "{mode}");
        d.input(Input::Point([0, 1, 2].map(|k| at[k] + 7.0 * along[k])));
        let solid = d.solid();
        let reach = |s: f64| {
            solid
                .iter()
                .map(|p| s * (0..3).map(|k| (p[k] - at[k]) * along[k]).sum::<f64>())
                .fold(f64::MIN, f64::max)
        };
        assert!(
            (reach(1.0) - 7.0).abs() < 1e-9 && reach(-1.0).abs() < 1e-9,
            "{mode}"
        );
    }
    // No axis while a base corner is picked.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["Vertical", "0,0,0"]);
    assert_eq!(d.session.axis_constraint(), None);
}

#[test]
fn the_preview_is_the_box_the_same_pick_commits() {
    let cases: [(&str, &[&str], P3); 6] = [
        ("Center", &["1,1,0", "3,2,0"], [3.0, 2.0, 4.0]),
        ("3Point", &["0,0,0", "4,3,0", "-6,8,0"], [-6.0, 8.0, 4.0]),
        (
            "EdgeMidpoint",
            &["0,0,0", "3,0,0", "1,2,0"],
            [1.0, 2.0, 4.0],
        ),
        ("Vertical", &["1,1,0", "5,1,0", "3"], [0.0, 4.0, 0.0]),
        ("Vertical", &["1,1,0", "5,1,0", "-3"], [0.0, -4.0, 0.0]),
        ("Diagonal", &["1,2,3"], [4.0, 1.0, -5.0]),
    ];
    for (mode, picks, cursor) in cases {
        let mut d = Drive::new(CPlane::WORLD_TOP);
        d.lines(&[mode]);
        d.lines(picks);
        let wires = d.wires(cursor);
        assert_eq!(wires.len(), 6, "{mode}: two loops and four edges");
        d.input(Input::Point(cursor));
        same_points(&wires.concat(), &d.solid());
    }
    // While the base is picked: nothing, the edge, then the base.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["Vertical"]);
    assert!(d.wires([1.0, 1.0, 0.0]).is_empty());
    d.lines(&["0,0,0"]);
    assert_eq!(
        d.wires([4.0, 0.0, 0.0]),
        vec![vec![[0.0; 3], [4.0, 0.0, 0.0]]]
    );
    d.lines(&["4,0,0"]);
    let below = d.wires([4.0, 0.0, -3.0]);
    same_points(
        &below[0],
        &[
            [0.0; 3],
            [4.0, 0.0, 0.0],
            [4.0, 0.0, -3.0],
            [0.0, 0.0, -3.0],
        ],
    );
    // A diagonal still in the CPlane shows its base.
    let mut d = Drive::new(CPlane::WORLD_TOP);
    d.lines(&["Diagonal", "0,0,0"]);
    let flat = d.wires([3.0, 2.0, 0.0]);
    assert_eq!(flat.len(), 1);
    same_points(&flat[0], &rect([0.0, 3.0], [0.0, 2.0], 0.0));
}

#[test]
fn a_box_that_is_not_finite_is_never_published() {
    for lines in [
        &["Diagonal", "-1e308,-1e308,-1e308", "1e308,1e308,1e308"][..],
        &["Center", "0,0,0", "1e308,1e308,0", "2"][..],
        &["Center", "-1e308,0,0", "1e308,1,0", "2"][..],
    ] {
        let mut d = Drive::new(CPlane::WORLD_TOP);
        let r = d.lines(lines);
        assert!(r.effect.is_none(), "{lines:?} {}", r.message);
    }
}
