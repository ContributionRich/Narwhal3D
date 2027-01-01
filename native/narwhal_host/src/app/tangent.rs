// SPDX-License-Identifier: GPL-3.0-or-later
//! `Tangent` of Circle and Arc (#467): curves are picked where the circle should touch
//! them. After two curves Enter draws the circle through the two tangent places; a radius
//! typed at the second prompt, or a third line, fixes the circle instead.
//!
//! The circles come from `narwhal_pure_core`: `tangent_pair` (Enter) and `tangent_circle`
//! (radius, three lines). Prompts and messages are today's `_TANGENT_STEPS` and
//! `_tangent_solution`. OURS: `FromFirstPoint`, and which of several circles is taken.
//!
//! `Tangent` of Sphere, Cone, Cylinder (#58), TruncatedCone, Torus and Tube (#59) asks the
//! same way, without Circle's `Point`; the circle becomes the base (a Sphere's great circle,
//! the middle line of a Torus) and the command goes on.

use super::curves1::{is_closed, typed_point, under_cursor};
use super::{App, Changed};
use crate::commands::Parked;
use crate::document::{Geometry, NurbsCurve};
use crate::geom;
use narwhal_command_core::primitives::Supplied;
use narwhal_host_document as hd;
use narwhal_pure_core::curve_fillet::{Plane3, Primitive3};
use narwhal_pure_core::nearest::{search, Nurbs};
use narwhal_pure_core::primitive_modes::PrimitiveFrame;
use narwhal_pure_core::{tangent_circle as solve, tangent_pair};

type P3 = [f64; 3];

/// A typed point may be this far from its curve, times the size of the curve.
const PICK_FRACTION: f64 = 0.05;

struct Pick {
    id: hd::Id,
    curve: NurbsCurve,
    at: P3,
}

/// The running Tangent flow.
pub(super) struct Running {
    /// `Circle`, `Arc`, or the parked command's name.
    what: &'static str,
    /// Sphere, Cone or Cylinder: waiting for the circle, with the options set so far.
    parked: Option<Parked>,
    picks: Vec<Pick>,
    radius: Option<f64>,
    /// The circle touches the first curve exactly where it was picked.
    from_first: bool,
}

struct Solution {
    center: P3,
    radius: f64,
    normal: P3,
    tangents: Vec<P3>,
}

impl From<solve::TangentCircle2> for Solution {
    fn from(c: solve::TangentCircle2) -> Self {
        Self {
            center: c.center,
            radius: c.radius,
            normal: c.normal,
            tangents: vec![c.tan_a, c.tan_b],
        }
    }
}

fn redrawn(geometry: bool) -> Changed {
    Changed {
        redraw: true,
        geometry,
        upload: geometry,
    }
}

fn nurbs(c: &NurbsCurve) -> Option<Nurbs<'_>> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}

fn sub(a: P3, b: P3) -> P3 {
    [0, 1, 2].map(|k| a[k] - b[k])
}

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(a: P3) -> P3 {
    let l = dot(a, a).sqrt();
    a.map(|x| x / l)
}

fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The ends of a straight curve.
fn ends(c: &NurbsCurve) -> Option<(P3, P3)> {
    let n = nurbs(c).filter(|_| super::effects_sweeps::is_linear(c))?;
    let (a, b) = n.domain();
    Some((n.point(a), n.point(b)))
}

/// A line or a whole circle as the exact shape it is.
fn primitive(c: &NurbsCurve) -> Option<Primitive3> {
    if let Some((p0, p1)) = ends(c) {
        return Some(Primitive3::Line { p0, p1 });
    }
    let r = narwhal_pure_core::dim_diameter::recognize_nurbs_circle(
        c.order, &c.knots, &c.cvs, c.rational,
    )
    .ok()
    .filter(|r| r.is_full_circle)?;
    Some(Primitive3::Circle {
        center: r.center,
        radius: r.radius,
        plane: Plane3 {
            origin: r.center,
            x_axis: r.x_axis,
            y_axis: r.y_axis,
            z_axis: r.normal,
        },
    })
}

/// Why there is no circle, in words.
fn reason(code: i32, r: &Running) -> String {
    match code {
        solve::ERR_NONPOSITIVE_RADIUS => "the radius must be positive".into(),
        solve::ERR_SAME_LINE => "the two lines are the same line".into(),
        solve::ERR_NOT_COPLANAR => "the curves are not in one plane".into(),
        solve::ERR_DEGENERATE_LINE => "a line has zero length".into(),
        solve::ERR_NO_PLANE => "the curves give no plane for a tangent circle".into(),
        solve::ERR_NO_THREE_LINE_SOLUTION => {
            "no circle is tangent to all three lines within their extents (two may be parallel, \
             or the lines do not bound a corner)"
                .into()
        }
        solve::ERR_NO_SOLUTION => match r.radius {
            Some(radius) => format!(
                "no circle of radius {} is tangent to both curves within their extents",
                shown(radius)
            ),
            None => "no circle is tangent to both curves within their extents".into(),
        },
        _ => "the curves have invalid data".into(),
    }
}

fn shown(x: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(x)
}

fn solution(r: &Running) -> Result<Solution, String> {
    if let [a, b, c] = r.picks.as_slice() {
        let [Some(la), Some(lb), Some(lc)] = [a, b, c].map(|p| ends(&p.curve)) else {
            return Err(
                "a circle tangent to THREE curves is built for three lines; curves and arcs are \
                 not implemented yet"
                    .into(),
            );
        };
        let s = solve::tangent_circle_three_lines([la, lb, lc], [a.at, b.at, c.at], 1e-9)
            .map_err(|e| reason(e, r))?;
        return Ok(Solution {
            center: s.center,
            radius: s.radius,
            normal: s.normal,
            tangents: s.tangents.to_vec(),
        });
    }
    let [a, b] = r.picks.as_slice() else {
        return Err("pick two curves first".into());
    };
    let (Some(na), Some(nb)) = (nurbs(&a.curve), nurbs(&b.curve)) else {
        return Err("the curves have invalid data".into());
    };
    let (ca, cb) = (is_closed(&a.curve), is_closed(&b.curve));
    let at_picks =
        |first| tangent_pair::tangent_circle_at_picks(&na, ca, &nb, cb, a.at, b.at, first);
    let Some(radius) = r.radius else {
        return at_picks(r.from_first)
            .map(Into::into)
            .map_err(|e| reason(e, r));
    };
    let made = match (primitive(&a.curve), primitive(&b.curve)) {
        (Some(pa), Some(pb)) => {
            solve::tangent_circle_two_primitives(pa, pb, radius, a.at, b.at, 1e-7)
        }
        _ => solve::tangent_circle_two_nurbs(&na, ca, &nb, cb, radius, a.at, b.at, 1e-7),
    };
    // Parallel lines and circles about one centre have a whole row of circles of the one
    // radius that fits, which the two solvers above do not see.
    made.or_else(|e| match at_picks(false) {
        Ok(c) if e == solve::ERR_NO_SOLUTION && (c.radius - radius).abs() <= 1e-9 * radius => Ok(c),
        _ => Err(e),
    })
    .map(Into::into)
    .map_err(|e| reason(e, r))
}

/// The arc of a tangent circle: the shorter way between two tangent points (OURS for a half
/// circle: the way the first curve runs), or from the first of three through the second.
fn arc(s: &Solution) -> Option<NurbsCurve> {
    if let [a, b, c] = s.tangents.as_slice() {
        return geom::arc3(*a, *b, *c);
    }
    let (a, b) = (s.tangents[0], s.tangents[1]);
    let (u, v) = (sub(a, s.center), sub(b, s.center));
    let mut middle = [0, 1, 2].map(|k| u[k] + v[k]);
    if dot(middle, middle).sqrt() < 1e-9 * s.radius {
        middle = cross(s.normal, u);
    }
    let middle = unit(middle);
    geom::arc3(a, [0, 1, 2].map(|k| s.center[k] + s.radius * middle[k]), b)
}

impl App {
    /// Circle or Arc handed its `Tangent` to the host (`Runner::take_tangent`).
    pub(super) fn tangent_start(&mut self, what: &'static str, radius: Option<f64>) {
        self.tangent = Some(Running {
            what,
            parked: None,
            picks: Vec::new(),
            radius,
            from_first: false,
        });
        self.hud.cmd.message(format!("{what}: Tangent mode"));
        self.sync();
    }

    /// Sphere, Cone or Cylinder waits for its tangent circle.
    pub(super) fn tangent_start_primitive(&mut self) {
        let what = match self.runner.active_name() {
            Some("Sphere") => "Sphere",
            Some("Cone") => "Cone",
            Some("TruncatedCone") => "TruncatedCone",
            Some("Torus") => "Torus",
            Some("Tube") => "Tube",
            _ => "Cylinder",
        };
        self.tangent = Some(Running {
            what,
            parked: self.runner.park(),
            picks: Vec::new(),
            radius: None,
            from_first: false,
        });
    }

    pub(super) fn tangent_prompt(&self) -> Option<String> {
        let r = self.tangent.as_ref()?;
        let yes_no = if r.from_first { "Yes" } else { "No" };
        if r.what == "Circle" {
            // MEASURED (live): "First tangent curve ( Point )", then "Second tangent curve
            // or radius <r> ( Point  FromFirstPoint )". OURS: no `<r>` (Enter there
            // cancels), FromFirstPoint shows its value, and the third prompt keeps it
            // instead of the reference's Radius (not implemented yet).
            return Some(match (r.picks.len(), r.radius) {
                (0, _) => "First tangent curve ( Point ):".into(),
                (1, None) => {
                    format!("Second tangent curve or radius ( Point  FromFirstPoint={yes_no} ):")
                }
                (1, Some(_)) => {
                    format!("Second tangent curve ( Point  FromFirstPoint={yes_no} ):")
                }
                _ => format!(
                    "Third tangent curve. Press Enter to draw circle from first two points ( \
                     Point  FromFirstPoint={yes_no} ):"
                ),
            });
        }
        Some(match (r.picks.len(), r.radius) {
            (0, _) => "First tangent curve:".into(),
            (1, None) => "Second tangent curve or radius:".into(),
            (1, Some(_)) => "Second tangent curve:".into(),
            _ => format!(
                "Third tangent curve. Press Enter to draw {} from first two points ( \
                 FromFirstPoint={yes_no} ):",
                if r.parked.is_some() {
                    "circle".into()
                } else {
                    r.what.to_lowercase()
                },
            ),
        })
    }

    pub(super) fn tangent_cancel(&mut self) -> Changed {
        let what = self.tangent.take().map_or("", |r| r.what);
        self.hud.cmd.message(format!("{what} cancelled"));
        self.sync();
        redrawn(false)
    }

    /// Reports `text` and goes on asking.
    fn tangent_say(&mut self, text: String) -> Changed {
        let what = self.tangent.as_ref().map_or("", |r| r.what);
        self.hud.cmd.message(format!("{what} Tangent: {text}"));
        self.sync();
        redrawn(false)
    }

    pub(super) fn tangent_input(&mut self, line: &str) -> Changed {
        let text = line.trim();
        let Some(r) = self.tangent.as_mut() else {
            return Changed::default();
        };
        let step = r.picks.len();
        if text.is_empty() {
            return match step {
                2 => self.tangent_finish(),
                _ => self.tangent_cancel(),
            };
        }
        if let Some(p) = typed_point(text) {
            let at = self.runner.cplane.to_world(p[0], p[1], p[2]);
            return self.tangent_near(at);
        }
        if let (1, Ok(radius)) = (step, text.parse::<f64>()) {
            if !(radius > 0.0 && radius.is_finite()) {
                return self.tangent_say("the radius must be positive".into());
            }
            r.radius = Some(radius);
            return self.tangent_say(format!("radius {}", shown(radius)));
        }
        let (name, value) = match text.split_once('=') {
            Some((n, v)) => (n.trim().to_lowercase(), v.trim().to_lowercase()),
            None => (text.to_lowercase(), String::new()),
        };
        if r.what == "Circle" && !name.is_empty() && "point".starts_with(&name) && value.is_empty()
        {
            return self.tangent_say("the Point option is not implemented yet".into());
        }
        // MEASURED (live): Circle offers FromFirstPoint from the second prompt on.
        let from_step = if r.what == "Circle" { 1 } else { 2 };
        if step >= from_step && !name.is_empty() && "fromfirstpoint".starts_with(&name) {
            r.from_first = match value.as_str() {
                "" => !r.from_first,
                "yes" | "y" => true,
                "no" | "n" => false,
                _ => return self.tangent_say("FromFirstPoint is Yes or No".into()),
            };
            self.sync();
            return redrawn(false);
        }
        self.tangent_say(format!("Unknown answer \"{text}\""))
    }

    /// A typed point: the curve nearest to it, when that is near enough.
    fn tangent_near(&mut self, at: P3) -> Changed {
        let mut best: Option<(f64, hd::Id, NurbsCurve)> = None;
        for o in &self.scene.doc.objects {
            let Geometry::Curve(c) = &o.geometry else {
                continue;
            };
            let Some(n) = nurbs(c).filter(|_| !self.scene.doc.locked.contains(&o.id)) else {
                continue;
            };
            let far = search(&n, at, is_closed(c)).distance;
            if best.as_ref().is_none_or(|b| far < b.0) {
                best = Some((far, hd::Id(o.id), c.clone()));
            }
        }
        let Some((far, id, curve)) = best else {
            return self.tangent_say("there is no curve to pick".into());
        };
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for h in curve.cvs.chunks_exact(4) {
            for k in 0..3 {
                lo[k] = lo[k].min(h[k] / h[3]);
                hi[k] = hi[k].max(h[k] / h[3]);
            }
        }
        let size = dot(sub(hi, lo), sub(hi, lo)).sqrt();
        if far > (PICK_FRACTION * size).max(1e-9) {
            let name = self.label_of(id);
            return self.tangent_say(format!(
                "that point is not on a curve (nearest is {name}, {} away)",
                shown(far)
            ));
        }
        self.tangent_pick(Pick { id, curve, at })
    }

    /// A click: the curve under the cursor, there. An object snap on the curve is exact.
    pub(super) fn tangent_click(&mut self, x: f64, y: f64) -> Changed {
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let o = &self.scene.doc.objects[k as usize];
        let id = hd::Id(o.id);
        let curve = match &o.geometry {
            Geometry::Curve(c) if nurbs(c).is_some() => c.clone(),
            _ => {
                let name = self.label_of(id);
                return self.tangent_say(format!("'{name}' is not a curve"));
            }
        };
        let n = nurbs(&curve).expect("checked");
        let snapped = self
            .snapped(x, y)
            .filter(|s| s.kind.is_some())
            .map(|s| s.point)
            .filter(|p| search(&n, *p, is_closed(&curve)).distance <= 1e-9);
        let under = || {
            let cam = self.view_camera(x, y)?;
            under_cursor(cam, &curve, x, y).map(|t| n.point(t))
        };
        let Some(at) = snapped.or_else(under) else {
            return Changed::default();
        };
        self.hud
            .cmd
            .message(format!("> {}", super::world_pick_text(at)));
        self.tangent_pick(Pick { id, curve, at })
    }

    fn tangent_pick(&mut self, pick: Pick) -> Changed {
        let name = self.label_of(pick.id);
        let r = self.tangent.as_mut().expect("running");
        if r.picks.iter().any(|p| p.id == pick.id) {
            return self.tangent_say(format!("pick a DIFFERENT curve each time ({name} twice)"));
        }
        if r.picks.len() == 2 && r.from_first {
            return self.tangent_say(
                "FromFirstPoint goes with two curves; press Enter, or set it to No".into(),
            );
        }
        r.picks.push(pick);
        if r.picks.len() == 3 || (r.picks.len() == 2 && r.radius.is_some()) {
            return self.tangent_finish();
        }
        self.sync();
        redrawn(false)
    }

    /// Draws the circle or arc as ONE Undo record; what cannot be drawn adds nothing.
    fn tangent_finish(&mut self) -> Changed {
        let mut r = self.tangent.take().expect("running");
        let what = r.what;
        // Circles and cylinders alike: seen from above the construction plane.
        let up = self.runner.cplane.z;
        let normal = |s: &Solution| {
            let flip = if dot(s.normal, up) < 0.0 { -1.0 } else { 1.0 };
            s.normal.map(|v| v * flip)
        };
        if let Some(parked) = r.parked.take() {
            let base = solution(&r)
                .map(|s| {
                    let (x, z) = (unit(sub(s.tangents[0], s.center)), unit(normal(&s)));
                    PrimitiveFrame {
                        center: s.center,
                        radius: s.radius,
                        xaxis: x,
                        yaxis: cross(z, x),
                        zaxis: z,
                    }
                })
                .map_err(|e| format!("{what} Tangent: {e}"));
            self.runner.unpark(parked);
            let step = self.runner.feed_primitive_data(Supplied::Tangent(base));
            let changed = self.log(step);
            self.sync();
            return changed;
        }
        let made = solution(&r).and_then(|s| {
            let curve = if what == "Arc" {
                arc(&s).ok_or("the tangent points give no arc")?
            } else {
                let x = unit(sub(s.tangents[0], s.center));
                geom::circle(s.center, s.radius, x, cross(normal(&s), x))
            };
            // As drawing any circle: the selection stays.
            let selected = self.scene.selected_ids();
            let made = self.add_named(what, vec![Geometry::Curve(curve)], vec![None])?;
            self.scene.reselect(&selected);
            self.scene.keep_after_rebuild = selected;
            Ok((s.radius, made))
        });
        let changed = made.is_ok();
        self.hud.cmd.message(match made {
            Ok((radius, names)) => {
                let new = self
                    .object_named(&names[0])
                    .map_or(what.to_string(), |(_, id)| self.label_of(id));
                let to: Vec<String> = r.picks.iter().map(|p| self.label_of(p.id)).collect();
                format!(
                    "Created {} (r={}) tangent to {}",
                    new,
                    shown(radius),
                    to.join(", ")
                )
            }
            Err(e) => format!("{what} Tangent: {e}"),
        });
        self.sync();
        redrawn(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use super::*;
    use narwhal_ui_core::routing::Key;

    fn length(a: P3) -> f64 {
        dot(a, a).sqrt()
    }

    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    /// Centre and radius of a drawn circle or arc, measured on the curve.
    fn round(c: &NurbsCurve) -> (P3, f64) {
        let r = narwhal_pure_core::dim_diameter::recognize_nurbs_circle(
            c.order, &c.knots, &c.cvs, c.rational,
        )
        .expect("a circle or arc");
        (r.center, r.radius)
    }

    fn near(p: P3, q: P3) -> bool {
        length(sub(p, q)) < 1e-9
    }

    /// Lines y = 0 and y = 4, from x = 0 to 10.
    fn lines() -> App {
        assert!(hd::opennurbs_available(), "must not skip");
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n10,0,0\nLine\n0,4,0\n10,4,0\n");
        a.scene.selected.clear();
        a
    }

    #[test]
    fn circle_tangent_enter_draws_from_the_first_two_points() {
        let mut a = lines();
        typed(&mut a, "Circle\nTangent\n");
        assert_eq!(last(&a), "Circle: Tangent mode");
        assert_eq!(a.prompt(), "First tangent curve ( Point ):");
        typed(&mut a, "Point\n");
        assert!(
            last(&a).contains("Point option is not implemented yet"),
            "{}",
            last(&a)
        );
        assert_eq!(a.prompt(), "First tangent curve ( Point ):");
        typed(&mut a, "3,0,0\n");
        assert_eq!(
            a.prompt(),
            "Second tangent curve or radius ( Point  FromFirstPoint=No ):"
        );
        typed(&mut a, "3,4,0\n");
        assert_eq!(
            a.prompt(),
            "Third tangent curve. Press Enter to draw circle from first two points ( \
             Point  FromFirstPoint=No ):"
        );
        assert_eq!(a.scene.doc.objects.len(), 2, "nothing before Enter");
        typed(&mut a, "\n");
        assert!(last(&a).contains("(r=2) tangent to "), "{}", last(&a));
        assert_eq!(a.prompt(), "Command:");
        let c = curve(&a, 2);
        assert!(is_closed(&c));
        let (at, r) = round(&c);
        assert!(
            (r - 2.0).abs() < 1e-12 && near(at, [3.0, 2.0, 0.0]),
            "{at:?} {r}"
        );
        assert!((at[1] - r).abs() < 1e-12 && (4.0 - at[1] - r).abs() < 1e-12);
        // One Undo step.
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        // The first point fixed, against halfway between the picks.
        for (option, x) in [("", 3.5), ("FromFirstPoint=Yes\n", 3.0), ("From\n", 3.0)] {
            typed(
                &mut a,
                &format!("Circle\nTangent\n3,0,0\n4,4,0\n{option}\n"),
            );
            let (at, _) = round(&curve(&a, 2));
            assert!(near(at, [x, 2.0, 0.0]), "{option}: {at:?}");
            typed(&mut a, "Undo\n");
        }
    }

    #[test]
    fn circle_tangent_offers_from_first_point_at_the_second_prompt() {
        let mut a = lines();
        typed(&mut a, "Circle\nTangent\n3,0,0\nPoint\n");
        assert_eq!(
            last(&a),
            "Circle Tangent: the Point option is not implemented yet"
        );
        typed(&mut a, "FromFirstPoint=Yes\n");
        assert_eq!(
            a.prompt(),
            "Second tangent curve or radius ( Point  FromFirstPoint=Yes ):"
        );
        typed(&mut a, "4,4,0\n\n");
        let (at, _) = round(&curve(&a, 2));
        assert!(near(at, [3.0, 2.0, 0.0]), "from the first point: {at:?}");
        // Arc's Tangent prompts are unchanged.
        typed(&mut a, "Arc\nTangent\n");
        assert_eq!(a.prompt(), "First tangent curve:");
    }

    #[test]
    fn circle_tangent_to_a_line_and_a_circle() {
        let mut a = lines();
        typed(&mut a, "Circle\n5,9,0\n2\n");
        // The circle's lowest point is (5, 7, 0) and the first line runs below it.
        typed(&mut a, "Circle\nTangent\n4,0,0\n4.5,7,0\n\n");
        let (at, r) = round(&curve(&a, 3));
        assert!((at[1] - r).abs() < 1e-9, "touches the line");
        assert!(
            (length(sub(at, [5.0, 9.0, 0.0])) - (r + 2.0)).abs() < 1e-9,
            "touches the circle"
        );
        assert!((at[0] - 4.2).abs() < 0.5, "near the picks: {at:?}");
        // With a radius: the circle of radius 4 that touches both, near the picks.
        typed(&mut a, "Circle\nTangent\n1,0,0\n4\n3,9,0\n");
        assert!(last(&a).contains("(r=4) tangent to "), "{}", last(&a));
        let (at, r) = round(&curve(&a, 4));
        assert!((r - 4.0).abs() < 1e-12 && (at[1] - 4.0).abs() < 1e-9);
        assert!((length(sub(at, [5.0, 9.0, 0.0])) - 6.0).abs() < 1e-9);
        assert!(at[0] < 5.0, "{at:?}");
    }

    #[test]
    fn circle_tangent_with_a_radius_that_cannot_touch_both_is_refused() {
        let mut a = lines();
        typed(&mut a, "Circle\nTangent\n3,0,0\n1\n");
        assert_eq!(last(&a), "Circle Tangent: radius 1");
        assert_eq!(
            a.prompt(),
            "Second tangent curve ( Point  FromFirstPoint=No ):"
        );
        typed(&mut a, "3,4,0\n");
        assert_eq!(
            last(&a),
            "Circle Tangent: no circle of radius 1 is tangent to both curves within their extents"
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(a.prompt(), "Command:");
        // The one radius that fits parallel lines.
        typed(&mut a, "Circle\nTangent\n3,0,0\n2\n5,4,0\n");
        let (at, r) = round(&curve(&a, 2));
        assert!(
            (r - 2.0).abs() < 1e-12 && near(at, [4.0, 2.0, 0.0]),
            "{at:?}"
        );
    }

    #[test]
    fn arc_tangent_draws_the_matching_arc() {
        let mut a = lines();
        typed(&mut a, "Line\n0,0,0\n0,10,0\n");
        typed(&mut a, "Arc\nTangent\n");
        assert_eq!(last(&a), "Arc: Tangent mode");
        typed(&mut a, "3,0,0\n3,4,0\n");
        assert!(a.prompt().contains("Press Enter to draw arc from"));
        typed(&mut a, "\n");
        // Half the circle, the way the first line runs.
        let c = curve(&a, 3);
        assert!(!is_closed(&c));
        let ((at, r), n) = (round(&c), nurbs(&c).unwrap());
        assert!((r - 2.0).abs() < 1e-12 && near(at, [3.0, 2.0, 0.0]));
        let (t0, t1) = n.domain();
        assert!(near(n.point(t0), [3.0, 0.0, 0.0]) && near(n.point(t1), [3.0, 4.0, 0.0]));
        assert!(near(n.point((t0 + t1) / 2.0), [5.0, 2.0, 0.0]));
        assert!(last(&a).starts_with("Created Arc"), "{}", last(&a));
        // The radius given before Tangent: the corner's fillet, the shorter way round.
        typed(&mut a, "Arc\nRadius=1.5\nTangent\n2,0,0\n");
        assert_eq!(a.prompt(), "Second tangent curve:");
        typed(&mut a, "0,2,0\n");
        let c = curve(&a, 4);
        let ((at, r), n) = (round(&c), nurbs(&c).unwrap());
        assert!((r - 1.5).abs() < 1e-12 && near(at, [1.5, 1.5, 0.0]));
        let (t0, t1) = n.domain();
        assert!(near(n.point(t0), [1.5, 0.0, 0.0]) && near(n.point(t1), [0.0, 1.5, 0.0]));
        assert!(length(n.point((t0 + t1) / 2.0)) < 1.5, "toward the corner");
    }

    #[test]
    fn tangent_to_three_lines_and_what_goes_wrong_by_name() {
        let mut a = lines();
        typed(&mut a, "Line\n0,0,0\n0,10,0\nCircle\n20,20,0\n1\n");
        typed(&mut a, "Circle\nTangent\n2,0,0\n");
        for (input, reason) in [
            ("4,0,0", "pick a DIFFERENT curve each time ("),
            ("5,2,0", "that point is not on a curve (nearest is "),
            ("-1", "the radius must be positive"),
            ("what", "Unknown answer \"what\""),
        ] {
            typed(&mut a, &format!("{input}\n"));
            assert!(last(&a).contains(reason), "{input}: {}", last(&a));
            assert_eq!(
                a.prompt(),
                "Second tangent curve or radius ( Point  FromFirstPoint=No ):",
                "goes on"
            );
        }
        typed(&mut a, "2,4,0\nFromFirstPoint=maybe\n");
        assert!(last(&a).contains("is Yes or No"));
        typed(&mut a, "FromFirstPoint=Yes\n0,2,0\n");
        assert!(last(&a).contains("goes with two curves"), "{}", last(&a));
        typed(&mut a, "FromFirstPoint=No\n0,2,0\n");
        let (at, r) = round(&curve(&a, 4));
        assert!(
            (r - 2.0).abs() < 1e-9 && near(at, [2.0, 2.0, 0.0]),
            "{at:?} {r}"
        );
        typed(&mut a, "Circle\nTangent\n2,0,0\n2,4,0\n19,20,0\n");
        assert!(last(&a).contains("built for three lines"), "{}", last(&a));
        // Too late, and Esc.
        typed(&mut a, "Circle\n0,0,0\nTangent\n");
        assert!(
            last(&a).contains("Tangent is chosen before the first point"),
            "{}",
            last(&a)
        );
        a.key(Key::Esc, 0, "");
        typed(&mut a, "Circle\nTangent\n2,0,0\n");
        a.key(Key::Esc, 0, "");
        assert_eq!(last(&a), "Circle cancelled");
        assert_eq!(a.prompt(), "Command:");
        assert_eq!(a.scene.doc.objects.len(), 5);
    }

    #[test]
    fn tangent_curves_are_clicked_where_they_should_touch() {
        let mut a = lines();
        a.scene.selected = vec![1];
        let click = |a: &mut App, p: P3| {
            let (x, y) = crate::snap::project(a.scene.camera(), p).unwrap();
            a.click(x, y);
            typed(a, "");
        };
        typed(&mut a, "Circle\nTangent\n");
        click(&mut a, [4.0, 2.0, 0.0]);
        assert_eq!(
            a.prompt(),
            "First tangent curve ( Point ):",
            "no curve there"
        );
        click(&mut a, [3.2, 0.0, 0.0]);
        click(&mut a, [3.8, 4.0, 0.0]);
        typed(&mut a, "\n");
        let (at, r) = round(&curve(&a, 2));
        assert!((r - 2.0).abs() < 1e-12);
        assert!((at[0] - 3.5).abs() < 1e-3, "{at:?}");
        let kept = a.scene.doc.objects[1].id;
        assert_eq!(a.scene.selected_ids(), [kept], "the selection stays");
    }

    /// The last object's exact faces, volume and bounds.
    #[cfg(feature = "exact")]
    fn solid(a: &App) -> (serde_json::Value, f64, Vec<f64>) {
        let id = a.scene.doc.objects.last().expect("an object").id;
        let d = a.history.authority.as_ref().unwrap();
        let o = d.doc.object(hd::Id(id)).unwrap();
        let m = o.master.as_ref().expect("a master").summary.as_ref();
        let b = m["bounds"]
            .as_array()
            .map(|v| v.iter().filter_map(|x| x.as_f64()).collect())
            .unwrap_or_default();
        (
            m["face_types"].clone(),
            m["volume"].as_f64().unwrap_or(0.0),
            b,
        )
    }

    #[cfg(feature = "exact")]
    #[test]
    fn sphere_cone_and_cylinder_stand_on_a_tangent_circle() {
        use std::f64::consts::PI;
        for (cmd, rest, faces, volume) in [
            (
                "Sphere",
                "",
                serde_json::json!({"SPHERE": 1}),
                32.0 * PI / 3.0,
            ),
            (
                "Cylinder",
                "5\n",
                serde_json::json!({"CYLINDER": 1, "PLANE": 2}),
                20.0 * PI,
            ),
            (
                "Cone",
                "6\n",
                serde_json::json!({"CONE": 1, "PLANE": 1}),
                8.0 * PI,
            ),
            (
                "TruncatedCone",
                "3\n1\n",
                serde_json::json!({"CONE": 1, "PLANE": 2}),
                7.0 * PI,
            ),
            (
                "Torus",
                "1\n",
                serde_json::json!({"TORUS": 1}),
                4.0 * PI * PI,
            ),
            (
                "Tube",
                "1\n5\n",
                serde_json::json!({"CYLINDER": 2, "PLANE": 2}),
                15.0 * PI,
            ),
            (
                // Turned to the picked end, 5 from the circle's centre.
                "Cylinder\nDirectionConstraint=None",
                "6,2,4\n",
                serde_json::json!({"CYLINDER": 1, "PLANE": 2}),
                20.0 * PI,
            ),
            (
                // What was set before Tangent still holds.
                "Cylinder\nBothSides=Yes",
                "5\n",
                serde_json::json!({"CYLINDER": 1, "PLANE": 2}),
                40.0 * PI,
            ),
        ] {
            let mut a = lines();
            typed(&mut a, &format!("{cmd}\nTangent\n"));
            assert_eq!(a.prompt(), "First tangent curve:", "{cmd}");
            typed(&mut a, "3,0,0\n");
            assert_eq!(a.prompt(), "Second tangent curve or radius:");
            typed(&mut a, "3,4,0\n");
            assert_eq!(
                a.prompt(),
                "Third tangent curve. Press Enter to draw circle from first two points ( \
                 FromFirstPoint=No ):"
            );
            assert_eq!(a.scene.doc.objects.len(), 2, "nothing before Enter");
            typed(&mut a, &format!("\n{rest}"));
            assert!(last(&a).starts_with("Created "), "{cmd}: {}", last(&a));
            assert_eq!(a.prompt(), "Command:");
            let (types, v, b) = solid(&a);
            assert_eq!(types, faces, "{cmd}");
            assert!((v - volume).abs() < 1e-9 * volume, "{cmd}: {v} {volume}");
            if cmd == "Sphere" {
                let want = [1.0, 0.0, -2.0, 5.0, 4.0, 2.0];
                assert!(
                    b.len() == 6 && (0..6).all(|k| (b[k] - want[k]).abs() < 1e-6),
                    "{b:?}"
                );
            }
            if cmd == "Cylinder" || cmd == "Cone" {
                // Up from the construction plane, whichever way the curves run.
                let up = rest.trim().parse::<f64>().unwrap();
                assert!(
                    b[2].abs() < 1e-6 && (b[5] - up).abs() < 1e-6,
                    "{cmd}: {b:?}"
                );
            }
            typed(&mut a, "Undo\n");
            assert_eq!(a.scene.doc.objects.len(), 2, "one Undo");
        }
    }

    #[test]
    fn a_primitive_tangent_stops_by_name_and_on_escape() {
        for cmd in [
            "Sphere",
            "Cone",
            "Cylinder",
            "TruncatedCone",
            "Torus",
            "Tube",
        ] {
            let mut a = lines();
            typed(&mut a, &format!("{cmd}\nTangent\n3,0,0\n1\n3,4,0\n"));
            assert_eq!(
                last(&a),
                format!(
                    "{cmd} Tangent: no circle of radius 1 is tangent to both curves within \
                     their extents"
                )
            );
            assert_eq!(a.prompt(), "Command:");
            typed(&mut a, &format!("{cmd}\nTangent\n3,0,0\n"));
            a.key(Key::Esc, 0, "");
            assert_eq!(last(&a), format!("{cmd} cancelled"));
            assert_eq!(a.prompt(), "Command:");
            assert_eq!(a.scene.doc.objects.len(), 2);
            // Nothing is left waiting: the next command runs as usual.
            typed(&mut a, "Point\n1,1,0\n");
            assert_eq!(a.scene.doc.objects.len(), 3, "{}", last(&a));
        }
    }

    #[test]
    fn project_osnap_switches_the_setting_inside_the_primitives() {
        for cmd in ["Sphere", "Cone", "Cylinder"] {
            let mut a = app();
            let was = a.osnap.project;
            typed(&mut a, &format!("{cmd}\n0,0,0\nProjectOsnap\n"));
            assert_eq!(a.osnap.project, !was, "{cmd}");
            let shown = if was { "No" } else { "Yes" };
            assert_eq!(last(&a), format!("{cmd}: ProjectOsnap={shown}"));
            assert_ne!(a.prompt(), "Command:", "still asking");
            typed(&mut a, "ProjectOsnap\n");
            assert_eq!(a.osnap.project, was, "{cmd}: and back");
            a.key(Key::Esc, 0, "");
            assert!(a.scene.doc.objects.is_empty());
        }
    }
}
