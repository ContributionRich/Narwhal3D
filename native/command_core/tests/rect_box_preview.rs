//! Live preview and cursor-signed typed values for the native `Rectangle`, `Plane` and `Box`.
//!
//! Expected wireframes are written from the retired Python previews (`preview.py`
//! `preview_rectangle` / `preview_plane` / `preview_box` and the Vertical / EdgeMidpoint
//! branches of `_variant_preview`) in closed form, and from the committed effect: a preview
//! must show exactly the rectangle the same pick would commit.
use narwhal_command_core::curve_output::OutputCurve;
use narwhal_command_core::engine::{CommandId, Error, Input, Reply, Session, Transition};
use narwhal_command_core::protocol::{CPlane, Context};

const TOL: f64 = 1e-12;

fn ctx() -> Context<'static> {
    Context {
        cplane: CPlane::WORLD_TOP,
        model_unit: "Millimeters",
        selection: &[],
    }
}

struct Drive {
    session: Session,
    request: u64,
}

impl Drive {
    fn new(command: CommandId) -> Self {
        let (session, _) = Session::new(command, 0, &ctx());
        Self {
            session,
            request: 0,
        }
    }

    fn input(&mut self, input: Input) -> Reply {
        self.request += 1;
        let (next, reply) = self.session.feed(self.request, 0, input, &ctx()).unwrap();
        self.session = next;
        reply
    }

    fn line(&mut self, text: &str) -> Reply {
        self.input(Input::Text(text))
    }

    fn preview(&mut self, cursor: [f64; 3]) -> Vec<Vec<[f64; 3]>> {
        self.session = self.session.set_preview_cursor(cursor).unwrap();
        self.session
            .preview_curves()
            .iter()
            .map(points_of)
            .collect()
    }

    fn effect_corners(&self, r: &Reply) -> Vec<[f64; 3]> {
        assert_eq!(r.transition, Transition::Effect, "{}", r.message);
        let e = r.effect.as_ref().unwrap();
        self.session.effect_points(r.request, e.id).unwrap()
    }
}

fn points_of(c: &OutputCurve) -> Vec<[f64; 3]> {
    c.cvs().chunks(4).map(|q| [q[0], q[1], q[2]]).collect()
}

fn close(a: [f64; 3], b: [f64; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= TOL)
}

fn assert_loop(line: &[[f64; 3]], corners: &[[f64; 3]]) {
    assert_eq!(line.len(), 5, "{line:?}");
    assert!(close(line[0], line[4]), "closed {line:?}");
    for c in corners {
        assert!(
            line[..4].iter().any(|p| close(*p, *c)),
            "{c:?} not in {line:?}"
        );
    }
}

#[test]
fn rectangle_preview_follows_the_cursor_at_the_first_corners_elevation() {
    let mut d = Drive::new(CommandId::Rectangle);
    assert!(
        d.preview([4.0, 3.0, 0.0]).is_empty(),
        "nothing before the first corner"
    );
    d.line("1,1,0");
    let p = d.preview([4.0, 3.0, 5.0]);
    assert_eq!(p.len(), 1);
    assert_loop(
        &p[0],
        &[
            [1.0, 1.0, 0.0],
            [4.0, 1.0, 0.0],
            [4.0, 3.0, 0.0],
            [1.0, 3.0, 0.0],
        ],
    );
    // Display only: the cursor answered nothing.
    let r = d.input(Input::Point([4.0, 3.0, 5.0]));
    let got = d.effect_corners(&r);
    assert_loop(&[got[0], got[1], got[2], got[3], got[0]], &p[0][..4]);
}

#[test]
fn a_typed_length_and_width_take_the_cursors_side() {
    let mut d = Drive::new(CommandId::Rectangle);
    d.line("Rounded");
    d.line("1,1,0");
    d.input(Input::TextWithCursor("5", [-3.0, 2.0, 0.0]));
    // Width step: the base rides the far side of the (negative) typed length.
    let p = d.preview([7.0, -1.0, 0.0]);
    assert_loop(
        &p[0],
        &[[1.0, 1.0, 0.0], [-4.0, 1.0, 0.0], [-4.0, -1.0, 0.0]],
    );
    // Enter with the cursor below: width = -length (a square on the cursor's side).
    d.input(Input::TextWithCursor("", [0.0, -3.0, 0.0]));
    let p = d.preview([0.0, 0.0, 0.0]);
    assert_loop(&p[0], &[[1.0, 1.0, 0.0], [-4.0, -4.0, 0.0]]);
    let r = d.line("0");
    let got = d.effect_corners(&r);
    assert!(
        got[..4].iter().any(|c| close(*c, [-4.0, -4.0, 0.0])),
        "{got:?}"
    );

    // Typed width, cursor above, no cursor for the length: +x.
    let mut d = Drive::new(CommandId::Rectangle);
    d.line("0,0,0");
    d.line("2");
    let r = d.input(Input::TextWithCursor("3", [1.0, -1.0, 0.0]));
    let got = d.effect_corners(&r);
    assert!(
        got[..4].iter().any(|c| close(*c, [2.0, -3.0, 0.0])),
        "{got:?}"
    );
}

#[test]
fn every_mode_previews_what_the_same_pick_commits() {
    // (mode, picks before the final, final cursor)
    let cases: [(&str, &[&str], [f64; 3]); 4] = [
        ("Center", &["2,2,0"], [5.0, 4.0, 0.0]),
        ("3Point", &["0,0,0", "4,2,0"], [1.0, 4.0, 0.0]),
        ("EdgeMidpoint", &["0,0,0", "3,1,0"], [-1.0, 4.0, 0.0]),
        ("Vertical", &["0,0,0", "4,0,0"], [4.0, 0.0, -3.0]),
    ];
    for (mode, picks, cursor) in cases {
        for command in [CommandId::Rectangle, CommandId::Plane] {
            if command == CommandId::Plane && mode == "Center" {
                continue;
            }
            let mut d = Drive::new(command);
            d.line(mode);
            for p in picks {
                d.line(p);
            }
            let p = d.preview(cursor);
            assert_eq!(p.len(), 1, "{mode} {command:?}");
            let mut r = d.input(Input::Point(cursor));
            if mode == "Vertical" {
                r = d.input(Input::Point(cursor));
            }
            let got = d.effect_corners(&r);
            assert_loop(&p[0], &got[..4]);
        }
    }
}

#[test]
fn vertical_and_edge_midpoint_guides_match_the_retired_preview() {
    let mut d = Drive::new(CommandId::Rectangle);
    d.line("Vertical");
    assert!(d.preview([1.0, 1.0, 0.0]).is_empty());
    d.line("0,0,0");
    assert_eq!(
        d.preview([4.0, 0.0, 0.0]),
        vec![vec![[0.0; 3], [4.0, 0.0, 0.0]]]
    );
    d.line("4,0,0");
    // Height from the cursor, on the cursor's side: retired h = dot(cursor - a, n).
    let p = d.preview([4.0, 0.0, -3.0]);
    assert_loop(
        &p[0],
        &[
            [0.0; 3],
            [4.0, 0.0, 0.0],
            [4.0, 0.0, -3.0],
            [0.0, 0.0, -3.0],
        ],
    );

    let mut d = Drive::new(CommandId::Rectangle);
    d.line("EdgeMidpoint");
    d.line("0,0,0");
    assert_eq!(
        d.preview([2.0, 1.0, 5.0]),
        vec![vec![[-2.0, -1.0, 0.0], [2.0, 1.0, 0.0]]]
    );
    // A side cursor on the edge line keeps the edge guide.
    d.line("2,1,0");
    assert_eq!(
        d.preview([4.0, 2.0, 0.0]),
        vec![vec![[-2.0, -1.0, 0.0], [2.0, 1.0, 0.0]]]
    );
}

#[test]
fn box_preview_is_the_base_then_the_wireframe_to_the_cursor_height() {
    let mut d = Drive::new(CommandId::Box);
    assert!(d.preview([1.0, 1.0, 0.0]).is_empty());
    d.line("0,0,0");
    let p = d.preview([4.0, 3.0, 0.0]);
    assert_eq!(p.len(), 1);
    assert_loop(
        &p[0],
        &[[0.0; 3], [4.0, 0.0, 0.0], [4.0, 3.0, 0.0], [0.0, 3.0, 0.0]],
    );
    d.line("4,3,0");
    assert_eq!(
        d.preview([4.0, 3.0, 0.0]).len(),
        1,
        "zero height: just the base"
    );
    let p = d.preview([9.0, 9.0, 2.0]);
    assert_eq!(p.len(), 6);
    assert_loop(&p[1], &[[0.0, 0.0, 2.0], [4.0, 3.0, 2.0]]);
    assert_eq!(p[2], vec![[0.0; 3], [0.0, 0.0, 2.0]]);
    // Below the base: the signed distance, so the box hangs down (retired preview_box).
    let p = d.preview([9.0, 9.0, -2.0]);
    assert_loop(&p[1], &[[0.0, 0.0, -2.0], [4.0, 3.0, -2.0]]);

    // Typed length then the width: the base follows the cursor's width.
    let mut d = Drive::new(CommandId::Box);
    d.line("0,0,0");
    d.line("4");
    let p = d.preview([4.0, 3.0, 0.0]);
    assert_loop(&p[0], &[[0.0; 3], [4.0, 3.0, 0.0]]);
    d.line("3");
    let p = d.preview([4.0, 3.0, 2.0]);
    assert_eq!(p.len(), 6);
    assert_loop(&p[0], &[[0.0; 3], [4.0, 3.0, 0.0]]);
}

#[test]
fn the_preview_cursor_is_refused_where_it_means_nothing() {
    let (s, _) = Session::new(CommandId::Point, 0, &ctx());
    assert_eq!(
        s.set_preview_cursor([0.0; 3]).err(),
        Some(Error::Unsupported)
    );
    let (s, _) = Session::new(CommandId::Rectangle, 0, &ctx());
    assert_eq!(
        s.set_preview_cursor([f64::NAN, 0.0, 0.0]).err(),
        Some(Error::Malformed)
    );
}

/// #1140: the host draws `primitive_preview` straight from the cursor; for Rectangle,
/// Plane and Box it must be exactly the `preview_curves` wireframe, at every step.
#[test]
fn primitive_preview_is_the_preview_curves_wireframe() {
    let same = |d: &mut Drive, cursor: [f64; 3]| {
        let direct = d.session.primitive_preview(cursor).unwrap_or_default();
        assert_eq!(direct, d.preview(cursor), "{cursor:?}");
        direct.len()
    };
    let mut d = Drive::new(CommandId::Rectangle);
    d.line("0,0,0");
    assert_eq!(same(&mut d, [4.0, 2.0, 0.0]), 1);
    let mut d = Drive::new(CommandId::Plane);
    d.line("1,1,0");
    assert_eq!(same(&mut d, [4.0, 2.0, 0.0]), 1);
    let mut d = Drive::new(CommandId::Box);
    d.line("0,0,0");
    assert_eq!(same(&mut d, [4.0, 3.0, 0.0]), 1);
    d.line("4,3,0");
    assert_eq!(same(&mut d, [9.0, 9.0, 2.0]), 6, "the height stage");
}
