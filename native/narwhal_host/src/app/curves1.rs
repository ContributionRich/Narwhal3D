//! Curve tools the host runs itself: Points, Lines, EvaluatePt, CloseCrv, MatchCrvDir,
//! InsertKnot and JoinCopy.
//!
//! Ported from `narwhal3d/commands.py` (PointsCmd, LinesCmd, EvaluatePtCmd, CloseCrvCmd,
//! MatchCrvDirCmd, InsertKnotCmd, JoinCopyCmd): the same prompts, options, defaults,
//! report lines, object names (`next_name`) and layers. Every edit is exact on the
//! curve's own NURBS (an endpoint CV moved, a knot inserted by Boehm's algorithm, a curve
//! reversed) and is ONE Undo record; nothing is tessellated.
//!
//! OURS (intended differences, reported):
//! - Typed object names answer by the object's name, else its id string (as measure.rs).
//! - InsertKnot's closest parameter is pure_core's exact `nearest::search`; Python samples.
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::nearest::Nurbs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Points,
    Lines,
    EvaluatePt,
    CloseCrv,
    MatchCrvDir,
    InsertKnot,
    JoinCopy,
}

const NAMES: [(&str, Kind); 7] = [
    ("Points", Kind::Points),
    ("Lines", Kind::Lines),
    ("EvaluatePt", Kind::EvaluatePt),
    ("CloseCrv", Kind::CloseCrv),
    ("MatchCrvDir", Kind::MatchCrvDir),
    ("InsertKnot", Kind::InsertKnot),
    ("JoinCopy", Kind::JoinCopy),
];

/// The command names this module runs (for `HOST_RUN_COMMANDS`).
#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    NAMES.iter().map(|(n, _)| *n).collect()
}

/// A running curve tool.
pub(super) struct Running {
    kind: Kind,
    points: Vec<P3>,
    /// MatchCrvDir: the curve to match (step 1 done). InsertKnot: the curve.
    first: Option<hd::Id>,
    reported: usize,
    /// CloseCrv options.
    close_wide: bool,
    tolerance: f64,
    /// InsertKnot options.
    midpoints: bool,
    symmetrical: bool,
}

fn quiet() -> Changed {
    Changed {
        redraw: true,
        ..Default::default()
    }
}

fn edited() -> Changed {
    Changed {
        redraw: true,
        geometry: true,
        upload: true,
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dist(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Python `_num`: `%.10g`, no -0.
pub(super) fn num(v: f64) -> String {
    let v = if v == 0.0 { 0.0 } else { v };
    let s = format!("{v:.9e}");
    let (m, e) = s.split_once('e').expect("exponent");
    let e: i32 = e.parse().expect("exponent");
    if (-5..10).contains(&e) {
        let decimals = (9 - e).max(0) as usize;
        let t = format!("{v:.decimals$}");
        if t.contains('.') {
            t.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            t
        }
    } else {
        let m = if m.contains('.') {
            m.trim_end_matches('0').trim_end_matches('.')
        } else {
            m
        };
        format!("{m}e{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
    }
}

fn xyz(p: P3) -> String {
    p.iter().map(|c| num(*c)).collect::<Vec<_>>().join(",")
}

/// A typed `x,y[,z]` point.
fn typed_point(text: &str) -> Option<P3> {
    let v: Vec<f64> = text
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .collect();
    (v.len() == text.split(',').count() && (v.len() == 2 || v.len() == 3))
        .then(|| [v[0], v[1], v.get(2).copied().unwrap_or(0.0)])
}

fn nurbs(c: &NurbsCurve) -> Option<Nurbs<'_>> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}

/// `ON_NurbsCurve::IsClosed`: at least four CVs, coincident ends, and the points at a
/// third and two thirds of the domain distinct from the start and each other.
pub(super) fn is_closed(c: &NurbsCurve) -> bool {
    let Some(n) = nurbs(c) else { return false };
    if c.cvs.len() / 4 < 4 {
        return false;
    }
    let (t0, t1) = n.domain();
    let (a, b) = (n.point(t0), n.point(t1));
    let scale = 1.0 + a.iter().chain(b.iter()).fold(0.0f64, |m, v| m.max(v.abs()));
    let near = |p: P3, q: P3| dist(p, q) <= 1e-12 * scale;
    if !near(a, b) {
        return false;
    }
    let p = n.point(t0 + (t1 - t0) / 3.0);
    let q = n.point(t0 + 2.0 * (t1 - t0) / 3.0);
    !near(a, p) && !near(a, q) && !near(p, q)
}

/// Boehm knot insertion (multiplicity 1) into an openNURBS curve at `t`; `None` when `t`
/// is outside the open domain or already a knot of full multiplicity (openNURBS
/// `InsertKnot` refuses both).
pub(super) fn insert_knot(c: &NurbsCurve, t: f64) -> Option<NurbsCurve> {
    let p = c.order - 1;
    let n = nurbs(c)?;
    let (t0, t1) = n.domain();
    if !(t > t0 && t < t1) {
        return None;
    }
    // Full knot vector U (openNURBS drops the two end knots).
    let mut u = Vec::with_capacity(c.knots.len() + 2);
    u.push(c.knots[0]);
    u.extend_from_slice(&c.knots);
    u.push(*c.knots.last()?);
    let s = u.iter().filter(|k| **k == t).count();
    if s >= p {
        return None;
    }
    // Span k: U[k] <= t < U[k+1].
    let k = (0..u.len() - 1)
        .rev()
        .find(|&i| u[i] <= t && t < u[i + 1])?;
    let cv = |i: usize| -> [f64; 4] {
        let h = &c.cvs[i * 4..i * 4 + 4];
        [h[0], h[1], h[2], h[3]]
    };
    let count = c.cvs.len() / 4;
    let mut out = Vec::with_capacity((count + 1) * 4);
    for i in 0..=count {
        let q = if i + p <= k {
            cv(i)
        } else if i > k - s {
            cv(i - 1)
        } else {
            let a = (t - u[i]) / (u[i + p] - u[i]);
            let (x, y) = (cv(i), cv(i - 1));
            [
                a * x[0] + (1.0 - a) * y[0],
                a * x[1] + (1.0 - a) * y[1],
                a * x[2] + (1.0 - a) * y[2],
                a * x[3] + (1.0 - a) * y[3],
            ]
        };
        out.extend_from_slice(&q);
    }
    let mut knots = c.knots.clone();
    let at = knots.iter().position(|k| *k > t).unwrap_or(knots.len());
    knots.insert(at, t);
    Some(NurbsCurve {
        order: c.order,
        knots,
        cvs: out,
        rational: c.rational,
    })
}

/// Python `_direction_samples`: open curves 33 points start to end, closed 64 as a loop.
fn direction_samples(c: &NurbsCurve) -> Option<(bool, Vec<P3>)> {
    let n = nurbs(c)?;
    let (t0, t1) = n.domain();
    let closed = is_closed(c);
    let count = if closed { 64 } else { 33 };
    let steps = if closed { count } else { count - 1 } as f64;
    Some((
        closed,
        (0..count)
            .map(|i| n.point(t0 + (t1 - t0) * i as f64 / steps))
            .collect(),
    ))
}

/// `native_curve_direction._REFUSALS`.
fn direction_refusal(code: i32) -> &'static str {
    match code {
        -2 => "an open curve cannot be matched with a closed curve",
        -3 => "is closed but has no usable plane to compare orientation in",
        -4 => "the curve to match is closed but has no usable plane to compare orientation in",
        _ => "has no direction (its start and end coincide and so does its middle)",
    }
}

impl Kind {
    fn name(self) -> &'static str {
        NAMES.iter().find(|(_, k)| *k == self).expect("named").0
    }
    fn options(self, r: &Running) -> Vec<String> {
        let yn = |b: bool| if b { "Yes" } else { "No" };
        match self {
            Kind::Points => vec!["Undo".into()],
            Kind::Lines if r.points.len() >= 3 => vec!["Close".into(), "Undo".into()],
            Kind::Lines => vec!["Undo".into()],
            Kind::EvaluatePt => vec!["Label".into()],
            Kind::CloseCrv => vec![
                format!("CloseWideGapsWithLine={}", yn(r.close_wide)),
                format!(
                    "Tolerance={}",
                    narwhal_pure_core::coords_message::py_format_g(r.tolerance)
                ),
            ],
            Kind::InsertKnot if r.first.is_some() => vec![
                "Automatic".into(),
                format!("Midpoints={}", yn(r.midpoints)),
                format!("Symmetrical={}", yn(r.symmetrical)),
            ],
            _ => Vec::new(),
        }
    }
    fn base_prompt(self, r: &Running) -> &'static str {
        let n = r.points.len() + 1;
        match self {
            Kind::Points if n == 1 => "Location of point object:",
            Kind::Points => "Location of point object. Press Enter when done:",
            Kind::Lines if n == 1 => "Start of line:",
            Kind::Lines if n == 2 => "End of line:",
            Kind::Lines => "End of line. Press Enter when done:",
            Kind::EvaluatePt => "Point to evaluate. Press Enter when done:",
            Kind::CloseCrv => "Select open curves to close:",
            Kind::MatchCrvDir if r.first.is_some() => "Select curves to change:",
            Kind::MatchCrvDir => "Select curve to match:",
            Kind::InsertKnot if r.first.is_some() => {
                "Point on curve to add knot. Press Enter when done:"
            }
            Kind::InsertKnot => "Select curve or surface for knot insertion:",
            Kind::JoinCopy => "Select objects to join:",
        }
    }
    fn wants_points(self, r: &Running) -> bool {
        matches!(self, Kind::Points | Kind::Lines | Kind::EvaluatePt)
            || (self == Kind::InsertKnot && r.first.is_some())
    }
}

/// `opts.format_prompt`: `base ( A  B=C ):`.
fn prompt(base: &str, options: &[String]) -> String {
    if options.is_empty() {
        return base.to_string();
    }
    let head = base.strip_suffix(':').unwrap_or(base);
    format!("{head} ( {} ):", options.join("  "))
}

/// The visible option `text` names (case-insensitive, a unique prefix), and its value.
fn match_option(text: &str, options: &[String]) -> Option<(String, Option<String>)> {
    let (name, value) = match text.split_once('=') {
        Some((n, v)) => (n.trim(), Some(v.trim().to_string())),
        None => (text.trim(), None),
    };
    if name.is_empty() {
        return None;
    }
    let names: Vec<&str> = options
        .iter()
        .map(|o| o.split('=').next().unwrap_or(o))
        .collect();
    if let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(name)) {
        return Some((n.to_string(), value));
    }
    let low = name.to_ascii_lowercase();
    let hits: Vec<&&str> = names
        .iter()
        .filter(|n| n.to_ascii_lowercase().starts_with(&low))
        .collect();
    (hits.len() == 1).then(|| (hits[0].to_string(), value))
}

fn yes(value: Option<String>, current: bool) -> Option<bool> {
    match value {
        None => Some(!current),
        Some(v) => narwhal_pure_core::options_coerce::parse_bool(&v),
    }
}

impl App {
    /// Starts a curve tool by name.
    pub(super) fn curve_tool_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let (name, kind) = NAMES
            .into_iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let ids = self.selected_ids();
        let mut r = Running {
            kind,
            points: Vec::new(),
            first: None,
            reported: 0,
            close_wide: true,
            tolerance: 0.0,
            midpoints: false,
            symmetrical: false,
        };
        match kind {
            // preselect_names = 1: a preselection answers the object step at once.
            Kind::CloseCrv if !ids.is_empty() => return Some(self.close_curves(&r, &ids)),
            Kind::JoinCopy if !ids.is_empty() => return Some(self.join_copy(&ids)),
            Kind::InsertKnot if !ids.is_empty() => r.first = Some(ids[0]),
            _ => {}
        }
        self.crv_tool = Some(r);
        self.ask_curve_tool();
        Some(quiet())
    }

    fn ask_curve_tool(&mut self) {
        let Some(r) = &self.crv_tool else { return };
        let text = prompt(r.kind.base_prompt(r), &r.kind.options(r));
        self.sync();
        self.hud.cmd.message(text);
    }

    fn curve_tool_end(&mut self, msg: String, changed: bool) -> Changed {
        self.crv_tool = None;
        if !msg.is_empty() {
            self.hud.cmd.message(msg);
        }
        self.sync();
        if changed {
            edited()
        } else {
            quiet()
        }
    }

    /// Reports `msg` and keeps the tool running.
    fn curve_tool_say(&mut self, msg: String, changed: bool) -> Changed {
        self.hud.cmd.message(msg);
        self.ask_curve_tool();
        if changed {
            edited()
        } else {
            quiet()
        }
    }

    pub(super) fn curve_tool_cancel(&mut self) -> Changed {
        self.curve_tool_end("Cancelled".into(), false)
    }

    /// A viewport click: a point for the point steps, else an object for the set steps.
    pub(super) fn curve_tool_click(&mut self, x: f64, y: f64) -> Changed {
        let r = self.crv_tool.as_ref().expect("running");
        if r.kind.wants_points(r) {
            return match self.snapped(x, y) {
                Some(s) => self.curve_tool_point(s.point),
                None => Changed::default(),
            };
        }
        let Some(k) = self.pick_object(x, y) else {
            return Changed::default();
        };
        let single = matches!(r.kind, Kind::InsertKnot)
            || (r.kind == Kind::MatchCrvDir && r.first.is_none());
        if single {
            let id = hd::Id(self.scene.doc.objects[k as usize].id);
            return self.curve_tool_objects(vec![id]);
        }
        if !self.scene.selected.contains(&k) {
            self.scene.selected.push(k);
        }
        self.sync();
        quiet()
    }

    fn curve_tool_point(&mut self, q: P3) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        match r.kind {
            Kind::Points | Kind::Lines => {
                r.points.push(q);
                self.ask_curve_tool();
                quiet()
            }
            Kind::EvaluatePt => {
                r.reported += 1;
                let [o, x, y, z] = self.scene.camera().cplane;
                let d = sub(q, o);
                let dot = |a: P3| a[0] * d[0] + a[1] * d[1] + a[2] * d[2];
                let local = [dot(x), dot(y), dot(z)];
                let msg = format!(
                    "Point in world coordinates = {}    CPlane coordinates = {}",
                    xyz(q),
                    xyz(local)
                );
                self.curve_tool_say(msg, false)
            }
            Kind::InsertKnot => {
                let id = r.first.expect("curve chosen");
                self.insert_knots_at(id, Some(q))
            }
            _ => quiet(),
        }
    }

    /// The object step answered (a click, Enter on the selection, or typed names).
    fn curve_tool_objects(&mut self, ids: Vec<hd::Id>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        match r.kind {
            Kind::CloseCrv => {
                let r = self.crv_tool.take().expect("running");
                self.close_curves(&r, &ids)
            }
            Kind::JoinCopy => {
                self.crv_tool = None;
                self.join_copy(&ids)
            }
            Kind::MatchCrvDir if r.first.is_none() => {
                r.first = Some(ids[0]);
                self.scene.selected.clear();
                self.ask_curve_tool();
                quiet()
            }
            Kind::MatchCrvDir => {
                let reference = r.first.expect("chosen");
                self.crv_tool = None;
                self.match_curve_direction(reference, &ids)
            }
            Kind::InsertKnot => {
                r.first = Some(ids[0]);
                self.scene.selected.clear();
                if r.midpoints {
                    return self.mark_knot_midpoints(ids[0]);
                }
                self.ask_curve_tool();
                quiet()
            }
            _ => quiet(),
        }
    }

    /// A typed answer: a point, an option, an object name or Enter.
    pub(super) fn curve_tool_input(&mut self, line: &str) -> Changed {
        let text = line.trim().to_string();
        let Some(r) = self.crv_tool.as_mut() else {
            return Changed::default();
        };
        let kind = r.kind;
        let name = kind.name();
        let options = kind.options(r);
        if let Some((opt, value)) = match_option(&text, &options) {
            return self.curve_tool_option(&opt, value);
        }
        if kind.wants_points(r) {
            if let Some(q) = typed_point(&text) {
                return self.curve_tool_point(q);
            }
            if !text.is_empty() {
                return self.curve_tool_say(format!("Unknown answer \"{text}\""), false);
            }
            // Enter.
            let r = self.crv_tool.as_ref().expect("running");
            return match kind {
                Kind::Points => {
                    let pts = r.points.clone();
                    self.add_points(pts)
                }
                Kind::Lines => {
                    let pts = r.points.clone();
                    self.add_lines(pts)
                }
                // "Press Enter when done": after a report Enter finishes.
                Kind::EvaluatePt if r.reported > 0 => self.curve_tool_end(String::new(), false),
                Kind::InsertKnot => self.curve_tool_end(String::new(), false),
                _ => self.curve_tool_cancel(),
            };
        }
        // An object step.
        if !text.is_empty() {
            let mut ids = Vec::new();
            for word in text.split_whitespace() {
                match self.object_named(word) {
                    Some((_, id)) => ids.push(id),
                    None => return self.curve_tool_say(format!("No object named '{word}'"), false),
                }
            }
            return self.curve_tool_objects(ids);
        }
        let ids = self.selected_ids();
        if ids.is_empty() {
            // cancel_on_empty_set (CloseCrv, MatchCrvDir); an empty set ends the others.
            let _ = name;
            return self.curve_tool_cancel();
        }
        self.curve_tool_objects(ids)
    }

    fn curve_tool_option(&mut self, opt: &str, value: Option<String>) -> Changed {
        let r = self.crv_tool.as_mut().expect("running");
        let name = r.kind.name();
        match (r.kind, opt) {
            (Kind::Points | Kind::Lines, "Undo") => {
                if r.points.pop().is_none() {
                    return self
                        .curve_tool_say(format!("{name}: there is no point to undo"), false);
                }
                let left = r.points.len();
                self.curve_tool_say(
                    format!("{name}: removed the last point ({left} left)"),
                    false,
                )
            }
            (Kind::Lines, "Close") => {
                let mut pts = r.points.clone();
                if dist(*pts.last().expect("three"), pts[0]) > 1e-9 {
                    pts.push(pts[0]);
                }
                self.add_lines(pts)
            }
            (Kind::CloseCrv, "CloseWideGapsWithLine") => {
                match yes(value, r.close_wide) {
                    Some(b) => r.close_wide = b,
                    None => {
                        return self.curve_tool_say(
                            "CloseWideGapsWithLine must be Yes or No".into(),
                            false,
                        )
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::CloseCrv, "Tolerance") => {
                match value.as_deref().map(str::parse::<f64>) {
                    Some(Ok(v)) if v.is_finite() => r.tolerance = v,
                    _ => return self.curve_tool_say("Tolerance: type a number".into(), false),
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::InsertKnot, "Midpoints") => {
                match yes(value, r.midpoints) {
                    Some(b) => r.midpoints = b,
                    None => {
                        return self.curve_tool_say("Midpoints must be Yes or No".into(), false)
                    }
                }
                if r.midpoints {
                    let id = r.first.expect("curve chosen");
                    return self.mark_knot_midpoints(id);
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::InsertKnot, "Symmetrical") => {
                match yes(value, r.symmetrical) {
                    Some(b) => r.symmetrical = b,
                    None => {
                        return self.curve_tool_say("Symmetrical must be Yes or No".into(), false)
                    }
                }
                self.ask_curve_tool();
                quiet()
            }
            (Kind::InsertKnot, "Automatic") => {
                let id = r.first.expect("curve chosen");
                self.insert_knots_at(id, None)
            }
            _ => self.curve_tool_say(
                format!("{name}: the {opt} option is not implemented yet"),
                false,
            ),
        }
    }

    /// Adds `geometry` named `base<n>` on `layers` (None: the current layer) as ONE record.
    fn add_named(
        &mut self,
        base: &str,
        geometry: Vec<Geometry>,
        layers: Vec<Option<hd::Id>>,
    ) -> Result<Vec<String>, String> {
        let attrs = self.history.named(base, layers);
        self.history.set_new_attrs(attrs, Vec::new());
        let r = self
            .history
            .add_all(&mut self.scene.doc, geometry, crate::edit::DEFAULT_COLOR);
        self.scene.rebuild();
        r
    }

    fn add_points(&mut self, pts: Vec<P3>) -> Changed {
        if pts.is_empty() {
            return self.curve_tool_end("Points: pick at least one location first".into(), false);
        }
        let n = pts.len();
        let layers = vec![None; n];
        if let Err(e) = self.add_named(
            "Point",
            pts.into_iter().map(Geometry::Point).collect(),
            layers,
        ) {
            return self.curve_tool_end(format!("Points: {e}"), false);
        }
        let s = if n != 1 { "s" } else { "" };
        self.curve_tool_end(format!("Created {n} point object{s}"), true)
    }

    fn add_lines(&mut self, pts: Vec<P3>) -> Changed {
        if pts.len() < 2 {
            return self.curve_tool_end("Lines: need at least 2 points".into(), false);
        }
        let lines: Vec<Geometry> = pts
            .windows(2)
            .map(|w| Geometry::Curve(crate::edit::line_curve(w[0], w[1])))
            .collect();
        let count = lines.len();
        let closed = if pts.len() >= 3 && dist(pts[pts.len() - 1], pts[0]) < 1e-9 {
            ", closed"
        } else {
            ""
        };
        if let Err(e) = self.add_named("Line", lines, vec![None; count]) {
            return self.curve_tool_end(format!("Lines: {e}"), false);
        }
        self.curve_tool_end(format!("Created {count} line object(s){closed}"), true)
    }

    fn display_name(&self, id: hd::Id) -> Option<String> {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id == id.0)
            .map(|o| o.id_string())
    }

    /// CloseCrv (Python CloseCrvCmd.execute).
    fn close_curves(&mut self, r: &Running, ids: &[hd::Id]) -> Changed {
        let tol = if r.tolerance > 0.0 { r.tolerance } else { 0.0 };
        let (mut moved, mut added, mut left_open) = (0, 0, 0);
        let (mut not_curves, mut already_closed) = (0, 0);
        let mut modified: Vec<(String, NurbsCurve)> = Vec::new();
        let mut segments: Vec<super::effects_curves::CloseSegment> = Vec::new();
        for &id in ids {
            let Some(g) = self.geometry_of(id) else {
                continue;
            };
            let Geometry::Curve(c) = g else {
                not_curves += 1;
                continue;
            };
            let Some(n) = nurbs(&c) else {
                not_curves += 1;
                continue;
            };
            if is_closed(&c) {
                already_closed += 1;
                continue;
            }
            let (t0, t1) = n.domain();
            let (start, end) = (n.point(t0), n.point(t1));
            let gap = dist(start, end);
            let display = self.display_name(id).expect("listed");
            if tol == 0.0 || gap <= tol {
                let count = c.cvs.len() / 4;
                if count < 2 {
                    left_open += 1;
                    continue;
                }
                let mut m = c.clone();
                let w = m.cvs[(count - 1) * 4 + 3];
                m.cvs[(count - 1) * 4..count * 4].copy_from_slice(&[
                    start[0] * w,
                    start[1] * w,
                    start[2] * w,
                    w,
                ]);
                if is_closed(&m) {
                    modified.push((display, m));
                    moved += 1;
                    continue;
                }
                // BH-0019 (OURS in Python): the move left the curve open -- close it with
                // a segment instead.
            }
            if !r.close_wide && tol > 0.0 && gap > tol {
                left_open += 1;
                continue;
            }
            segments.push((display, c, end, start, self.layer_id_of(id)));
        }
        // ONE Undo record: the moved endpoints and the joined replacements together.
        let changed = !modified.is_empty() || !segments.is_empty();
        if changed {
            match self.close_with_segments(&modified, &segments, tol.max(1e-9)) {
                Ok(n) => {
                    added += n;
                    left_open += segments.len() - n;
                }
                Err(e) => return self.curve_tool_end(format!("CloseCrv: {e}"), false),
            }
        }
        let mut parts = Vec::new();
        if added > 0 {
            parts.push(format!("{added} by adding segments"));
        }
        if moved > 0 {
            parts.push(format!("{moved} by moving endpoints"));
        }
        let mut extras = Vec::new();
        if left_open > 0 {
            extras.push(format!("{left_open} left open"));
        }
        if not_curves > 0 {
            extras.push(format!("{not_curves} not a curve"));
        }
        if already_closed > 0 {
            extras.push(format!("{already_closed} already closed"));
        }
        if added == 0 && moved == 0 {
            let mut msg = "CloseCrv: no open curves closed".to_string();
            if !extras.is_empty() {
                msg += &format!(" ({})", extras.join(", "));
            }
            return self.curve_tool_end(msg, false);
        }
        parts.extend(extras);
        self.curve_tool_end(format!("Closed {}.", parts.join(" and ")), true)
    }

    /// MatchCrvDir (Python MatchCrvDirCmd.execute): every target decided first; any
    /// refusal changes nothing; one Undo record reverses the rest.
    fn match_curve_direction(&mut self, reference: hd::Id, targets: &[hd::Id]) -> Changed {
        use narwhal_pure_core::curve_direction::{must_reverse, Samples};
        let ref_name = self.label_of(reference);
        let Some(Geometry::Curve(rc)) = self.geometry_of(reference) else {
            return self.curve_tool_end(format!("MatchCrvDir: {ref_name} is not a curve"), false);
        };
        let targets: Vec<hd::Id> = targets
            .iter()
            .copied()
            .filter(|t| *t != reference)
            .collect();
        if targets.is_empty() {
            return self.curve_tool_end(
                "MatchCrvDir: no curves to change (the curve to match was skipped)".into(),
                false,
            );
        }
        let Some((ref_closed, ref_points)) = direction_samples(&rc) else {
            return self.curve_tool_end(format!("MatchCrvDir: {ref_name} is not a curve"), false);
        };
        let (mut reverse, mut matching, mut refused) = (Vec::new(), 0, Vec::new());
        for id in targets {
            let name = self.label_of(id);
            match self.geometry_of(id) {
                Some(Geometry::Curve(c)) => {
                    let Some((closed, points)) = direction_samples(&c) else {
                        refused.push(format!(
                            "{name}: is not a curve -- MatchCrvDir applies to curves"
                        ));
                        continue;
                    };
                    match must_reverse(
                        Samples {
                            closed: ref_closed,
                            points: &ref_points,
                        },
                        Samples {
                            closed,
                            points: &points,
                        },
                    ) {
                        Ok(true) => reverse.push(self.display_name(id).expect("listed")),
                        Ok(false) => matching += 1,
                        Err(code) => refused.push(format!("{name}: {}", direction_refusal(code))),
                    }
                }
                None => refused.push(format!("{name}: no object by that name")),
                _ => refused.push(format!(
                    "{name}: is not a curve -- MatchCrvDir applies to curves"
                )),
            }
        }
        if !refused.is_empty() {
            let head = format!("MatchCrvDir: nothing changed -- {} refused", refused.len());
            return self.curve_tool_end(
                [head]
                    .into_iter()
                    .chain(refused)
                    .collect::<Vec<_>>()
                    .join("\n"),
                false,
            );
        }
        if !reverse.is_empty() {
            let r = self.history.modify(&mut self.scene.doc, &reverse, |g| {
                if let Geometry::Curve(c) = g {
                    *c = crate::authority::reversed(c);
                }
                Ok(())
            });
            self.scene.rebuild();
            if let Err(e) = r {
                return self.curve_tool_end(format!("MatchCrvDir: {e}"), false);
            }
        }
        let plural = if reverse.len() == 1 {
            "curve"
        } else {
            "curves"
        };
        let n = reverse.len();
        self.curve_tool_end(
            format!("MatchCrvDir: {n} {plural} reversed, {matching} already matching"),
            n > 0,
        )
    }

    /// InsertKnot's curve, or the refusal.
    fn knot_curve(&self, id: hd::Id) -> Result<(String, NurbsCurve), String> {
        let name = self.label_of(id);
        match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if nurbs(&c).is_some() => Ok((name, c)),
            None => Err(format!("No object named '{name}'")),
            _ => Err(format!(
                "InsertKnot: '{name}' is not a curve (knot insertion on surfaces needs a \
                 direction, which this command does not take)"
            )),
        }
    }

    /// `Midpoints=Yes`: a point object midway along each span; the command finishes.
    fn mark_knot_midpoints(&mut self, id: hd::Id) -> Changed {
        let c = match self.knot_curve(id) {
            Ok((_, c)) => c,
            Err(e) => return self.curve_tool_end(e, false),
        };
        let n = nurbs(&c).expect("checked");
        let mut knots = c.knots.clone();
        knots.dedup();
        let pts: Vec<Geometry> = knots
            .windows(2)
            .filter(|w| w[1] > w[0])
            .map(|w| Geometry::Point(n.point((w[0] + w[1]) / 2.0)))
            .collect();
        let count = pts.len();
        if let Err(e) = self.add_named("Point", pts, vec![None; count]) {
            return self.curve_tool_end(format!("InsertKnot: {e}"), false);
        }
        self.curve_tool_end(format!("InsertKnot: {count} midpoint markers placed"), true)
    }

    /// One knot at the parameter closest to `at` (with `Symmetrical` its mirror too), or
    /// with `at` None (Automatic) one halfway along every span: ONE Undo record, and the
    /// loop asks for the next point.
    fn insert_knots_at(&mut self, id: hd::Id, at: Option<P3>) -> Changed {
        let (name, c) = match self.knot_curve(id) {
            Ok(v) => v,
            Err(e) => return self.curve_tool_end(e, false),
        };
        let symmetrical = self.crv_tool.as_ref().is_some_and(|r| r.symmetrical);
        let n = nurbs(&c).expect("checked");
        let params: Vec<f64> = match at {
            Some(q) => {
                let t = narwhal_pure_core::nearest::search(&n, q, is_closed(&c)).t;
                let (t0, t1) = n.domain();
                let mirror = t0 + t1 - t;
                let mut ps = vec![t];
                if symmetrical && (mirror - t).abs() > 1e-12 {
                    ps.push(mirror);
                }
                ps.sort_by(f64::total_cmp);
                ps
            }
            None => {
                let mut knots = c.knots.clone();
                knots.dedup();
                knots
                    .windows(2)
                    .filter(|w| w[1] > w[0])
                    .map(|w| (w[0] + w[1]) / 2.0)
                    .collect()
            }
        };
        let mut out = c.clone();
        for &t in &params {
            if let Some(k) = insert_knot(&out, t) {
                out = k;
            }
        }
        let display = self.display_name(id).expect("listed");
        if out != c {
            let r = self.history.modify(&mut self.scene.doc, &[display], |g| {
                *g = Geometry::Curve(out.clone());
                Ok(())
            });
            self.scene.rebuild();
            if let Err(e) = r {
                return self.curve_tool_end(format!("InsertKnot: {e}"), false);
            }
        }
        let shown = params
            .iter()
            .map(|t| narwhal_pure_core::coords_message::py_format_g(*t))
            .collect::<Vec<_>>()
            .join(", ");
        let s = if params.len() != 1 { "s" } else { "" };
        self.curve_tool_say(format!("{name}: knot{s} inserted at {shown}"), out != c)
    }

    /// JoinCopy (Python JoinCopyCmd): Join, keeping the inputs.
    fn join_copy(&mut self, ids: &[hd::Id]) -> Changed {
        let names: Vec<String> = ids.iter().filter_map(|id| self.display_name(*id)).collect();
        let msg = if names.len() < 2 {
            "JoinCopy: select at least two objects to join".to_string()
        } else {
            match self.join_as(names, "JoinCopy", true) {
                Ok((m, _)) => m,
                Err(e) => e,
            }
        };
        let changed = msg.starts_with("Joined copies of");
        self.curve_tool_end(msg, changed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.starts_with(line))
    }

    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    #[test]
    fn every_tool_is_host_run() {
        for n in names() {
            assert!(super::super::HOST_RUN_COMMANDS.contains(&n), "{n}");
        }
    }

    #[test]
    fn num_is_python_10g() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(-0.0), "0");
        assert_eq!(num(2.5), "2.5");
        assert_eq!(num(1.0 / 3.0), "0.3333333333");
        assert_eq!(num(1e-7), "1e-07");
        assert_eq!(num(12345678901.0), "1.23456789e+10");
    }

    #[test]
    fn points_and_lines_like_python() {
        let mut a = app();
        typed(&mut a, "Points\n");
        assert!(said(&a, "Location of point object ( Undo ):"));
        typed(&mut a, "1,2,3\n4,5,6\nUndo\n7,8,9\n");
        assert!(said(&a, "Points: removed the last point (1 left)"));
        assert!(said(
            &a,
            "Location of point object. Press Enter when done ( Undo ):"
        ));
        typed(&mut a, "\n");
        assert!(said(&a, "Created 2 point objects"));
        assert_eq!(a.scene.doc.objects.len(), 2);
        assert_eq!(
            a.scene.doc.objects[1].geometry,
            Geometry::Point([7.0, 8.0, 9.0])
        );
        // One Undo removes both.
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 0);

        typed(&mut a, "Lines\n0,0,0\n");
        assert!(said(&a, "End of line ( Undo ):"));
        typed(&mut a, "4,0,0\n4,3,0\n");
        assert!(said(
            &a,
            "End of line. Press Enter when done ( Close  Undo ):"
        ));
        typed(&mut a, "Close\n");
        assert!(said(&a, "Created 3 line object(s), closed"));
        assert_eq!(a.scene.doc.objects.len(), 3);
        let c = curve(&a, 2);
        assert_eq!(c.order, 2);
        assert_eq!(&c.cvs[4..7], &[0.0, 0.0, 0.0]);
        typed(&mut a, "Lines\n1,1,1\n\n");
        assert!(said(&a, "Lines: need at least 2 points"));
    }

    #[test]
    fn evaluate_pt_world_and_cplane() {
        let mut a = app();
        typed(&mut a, "EvaluatePt\n");
        assert!(said(
            &a,
            "Point to evaluate. Press Enter when done ( Label ):"
        ));
        typed(&mut a, "1.5,-2,3\n");
        assert!(said(
            &a,
            "Point in world coordinates = 1.5,-2,3    CPlane coordinates = 1.5,-2,3"
        ));
        typed(&mut a, "Label\n");
        assert!(said(
            &a,
            "EvaluatePt: the Label option is not implemented yet"
        ));
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
    }

    #[test]
    fn close_crv_moves_or_adds_like_python() {
        let mut a = app();
        // An open 4-point polyline (gap 0.1) and a 3-point one.
        typed(&mut a, "Polyline\n0,0,0\n4,0,0\n4,3,0\n0,0.1,0\n\n");
        typed(&mut a, "Polyline\n10,0,0\n14,0,0\n14,3,0\n\n");
        typed(&mut a, "Circle\n0,0,5\n2\n");
        let n = a.scene.doc.objects.len();
        assert_eq!(n, 3);
        a.scene.selected = vec![0, 1, 2];
        a.sync();
        typed(&mut a, "CloseCrv\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(
                &a,
                "Closed 1 by adding segments and 1 by moving endpoints and 1 already closed."
            ),
            "{t}"
        );
        // The moved curve is closed exactly at its start; the 3-point one became a
        // closed 4-CV polyline (named Curve<n>, on its layer).
        let moved = a
            .scene
            .doc
            .objects
            .iter()
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(c.clone()),
                _ => None,
            })
            .filter(is_closed)
            .count();
        assert_eq!(moved, 3, "{t}");
        typed(&mut a, "Undo\n");
        let open = a
            .scene
            .doc
            .objects
            .iter()
            .filter(|o| matches!(&o.geometry, Geometry::Curve(c) if !is_closed(c)))
            .count();
        assert_eq!(open, 2, "one Undo restores both");

        // Tolerance > gap 0.1 and CloseWideGapsWithLine=No: the wide one stays open.
        a.scene.selected.clear();
        a.sync();
        typed(&mut a, "CloseCrv\n");
        assert!(said(
            &a,
            "Select open curves to close ( CloseWideGapsWithLine=Yes  Tolerance=0 ):"
        ));
        typed(&mut a, "CloseWideGapsWithLine=No\nTolerance=0.01\n");
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(&mut a, &format!("{}\n", ids[..2].join(" ")));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(&a, "CloseCrv: no open curves closed (2 left open)"),
            "{t}"
        );
    }

    #[test]
    fn insert_knot_keeps_the_shape() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n2\n");
        let before = curve(&a, 0);
        let n0 = nurbs(&before).unwrap();
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "InsertKnot\n");
        assert!(said(
            &a,
            "Point on curve to add knot. Press Enter when done ( Automatic  Midpoints=No  Symmetrical=No ):"
        ));
        typed(&mut a, "1,-3,0\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(t.contains(": knot inserted at "), "{t}");
        let after = curve(&a, 0);
        assert_eq!(after.cvs.len() / 4, 10, "{t}");
        let n1 = nurbs(&after).unwrap();
        for i in 0..=40 {
            let s = i as f64 / 40.0;
            let (t0, t1) = n0.domain();
            let p = n0.point(t0 + (t1 - t0) * s);
            let q = n1.point(t0 + (t1 - t0) * s);
            assert!(dist(p, q) < 1e-12, "shape changed at {s}");
        }
        typed(&mut a, "Automatic\n");
        assert!(said(&a, "Point on curve to add knot"));
        assert!(curve(&a, 0).cvs.len() / 4 > 10);
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0).cvs.len() / 4, 10, "one Undo per insertion");
    }

    #[test]
    fn match_crv_dir_like_python() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        typed(&mut a, "Line\n5,1,0\n0,1,0\n");
        typed(&mut a, "Line\n0,2,0\n5,2,0\n");
        let ids: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        typed(&mut a, "MatchCrvDir\n");
        assert!(said(&a, "Select curve to match:"));
        typed(&mut a, &format!("{}\n", ids[0]));
        assert!(said(&a, "Select curves to change:"));
        typed(&mut a, &format!("{} {} {}\n", ids[0], ids[1], ids[2]));
        let t = a.hud.cmd.transcript().join("\n");
        assert!(
            said(&a, "MatchCrvDir: 1 curve reversed, 1 already matching"),
            "{t}"
        );
        let k = a
            .scene
            .doc
            .objects
            .iter()
            .position(|o| o.id_string() == ids[1])
            .unwrap();
        assert_eq!(&curve(&a, k).cvs[0..3], &[0.0, 1.0, 0.0]);
    }

    #[test]
    fn join_copy_keeps_inputs() {
        let mut a = app();
        typed(&mut a, "Line\n0,0,0\n5,0,0\n");
        typed(&mut a, "Line\n5,0,0\n5,3,0\n");
        a.scene.selected = vec![0, 1];
        a.sync();
        typed(&mut a, "JoinCopy\n");
        let t = a.hud.cmd.transcript().join("\n");
        assert!(said(&a, "Joined copies of 2 curves into 1: "), "{t}");
        assert_eq!(a.scene.doc.objects.len(), 3, "inputs kept");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "JoinCopy\n");
        assert!(said(&a, "JoinCopy: select at least two objects to join"));
    }
}
