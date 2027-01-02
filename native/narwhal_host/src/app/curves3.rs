// SPDX-License-Identifier: GPL-3.0-or-later
//! Curve commands the host runs itself: InterpCrv, Helix, Spiral, Parabola, HandleCurve,
//! Parabola3Pt and Hyperbola (#1303: `Parabola3PtCmd`, `HyperbolaCmd`).
//!
//! Ported from `narwhal3d/commands.py` (InterpCrvCmd, HelixCmd, SpiralCmd, `_CoilCmd`,
//! `_StickySizeMixin`, ParabolaCmd, HandleCurveCmd): the same prompts, options, defaults,
//! report lines, object names (`next_name`) and layers. Prompts and option parsing are
//! command_core's `Protocol` (the Python `Command` base port); every curve is the exact
//! NURBS the Python command builds through the same pure_core solver (interpolation,
//! coil plan, parabola control net, HandleCurve plan), added as ONE Undo record.
//!
//! Each command draws `preview.py`'s live preview with the same pure_core ops
//! ([`App::curve3_preview`]); display only, nothing reaches the document before the
//! command finishes.
//!
//! Helix/Spiral `AroundCurve` is implemented (MATCH `narwhal3d/commands.py` `_CoilCmd`):
//! the axis prompts are replaced by a curve-selection step, and the coil is pure_core's
//! rotation-minimizing around-curve planner -- the same Rust solver today's app calls
//! through `native_coil.plan_around_curve`. Exact NURBS, never a mesh.
//! OURS: the document tolerance is the Python default 0.01 (`units.document_tolerance`
//! with no model), as the native Polyline autoclose uses.
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_command_core::handle_curve_session_v1 as hcs;
use narwhal_command_core::protocol::{
    Arg, CPlane, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol,
    StepKind, Value,
};
use narwhal_command_core::text;
use narwhal_pure_core::coords_message::{py_format_g, py_format_g_prec};
use std::sync::Arc;

/// `_document_tolerance(ctx)` with no model: the documented default.
const TOLERANCE: f64 = 0.01;
/// `_CoilCmd.DEFAULT_TURNS`.
const DEFAULT_TURNS: f64 = 10.0;
/// `native_coil.MAX_TURNS`: the AroundCurve turn ceiling (pure_core enforces the same).
const MAX_AROUND_TURNS: f64 = 1000.0;
/// `native_coil.MAX_SPANS_PER_TURN`: the around-curve planner's span ceiling per turn, used
/// to pre-compute the FFI output capacities (the same formula).
const MAX_AROUND_SPANS_PER_TURN: f64 = 96.0;
/// `preview.py` sampling: 24 samples per InterpCrv span, 64 for a parabola.
const INTERP_SAMPLES: u32 = 24;
const CURVE_SAMPLES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    InterpCrv,
    Helix,
    Spiral,
    Parabola,
    HandleCurve,
    Parabola3Pt,
    Hyperbola,
}

const NAMES: &[(&str, Kind)] = &[
    ("InterpCrv", Kind::InterpCrv),
    ("Helix", Kind::Helix),
    ("Spiral", Kind::Spiral),
    ("Parabola", Kind::Parabola),
    ("HandleCurve", Kind::HandleCurve),
    ("Parabola3Pt", Kind::Parabola3Pt),
    ("Hyperbola", Kind::Hyperbola),
];

/// The command names this module runs (for `HOST_RUN_COMMANDS`).
#[cfg(test)]
pub(super) fn names() -> Vec<&'static str> {
    NAMES.iter().map(|(n, _)| *n).collect()
}

/// `_StickySizeMixin` values, per command for the process (Helix radius; Spiral radii).
#[derive(Clone, Debug)]
pub(super) struct Sticky {
    helix: f64,
    spiral: [f64; 2],
    /// InterpCrv Degree and Knots (0 Uniform, 1 Chord, 2 SqrtChrd), remembered across runs.
    interp: (i64, u8),
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            helix: 1.0,
            spiral: [1.0, 0.0],
            interp: (3, 1),
        }
    }
}

/// `_CoilCmd` state.
#[derive(Clone, Debug, Default)]
struct Coil {
    pitch_mode: bool,
    reverse: bool,
    vertical: bool,
    flat: bool,
    diameter: bool,
    /// A typed radius waiting on the radius prompt (`_locked_radius`).
    locked: Option<f64>,
    /// Helix Vertical: a typed axis length waiting for Enter (`_locked_axis`).
    locked_axis: Option<f64>,
    last_turns: f64,
    last_pitch: f64,
    /// `_CoilCmd._around_curve`.
    around: bool,
    /// The selected spine curve's openNURBS record (AroundCurve mode).
    spine: Option<Spine>,
    /// `_CoilCmd._around_radial_hint`: a picked start point's direction, already
    /// projected perpendicular to the spine's start tangent.
    hint: Option<P3>,
    /// The first radius pick on an axis coil: the reference help's "Pick the first
    /// radius and start point" -- the coil starts in this point's direction.
    start_pick: Option<P3>,
    /// `_CoilCmd._around_size_modes`: the Diameter/Radius mode in force when each
    /// radius was committed (Spiral's two radius steps).
    around_size: [Option<bool>; 2],
}

/// The spine curve's openNURBS record, as `_prepare_around_curve` hands it to the
/// planner (homogeneous cvs, stride 4).
#[derive(Clone, Debug)]
struct Spine {
    order: usize,
    knots: Vec<f64>,
    cvs: Vec<f64>,
    rational: bool,
}

/// A running curve command.
pub(super) struct Running {
    kind: Kind,
    proto: Protocol,
    hc: Option<hcs::HandleCurveSessionV1>,
    hc_request: u64,
    coil: Coil,
    vertex: bool,
    /// Hyperbola's construction (`HyperbolaCmd._mode`), a pure_core mode code.
    hyperbola: u32,
    /// InterpCrv StartTangent / EndTangent (#1703): the set directions.
    tangents: [Option<P3>; 2],
    /// InterpCrv: the direction point being asked for (0 start, 1 end).
    asking_tangent: Option<usize>,
    /// InterpCrv: StartTangent chosen before the start point; asked right after it.
    start_tangent_next: bool,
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

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn mode(name: &str) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::Mode,
        default: None,
    }
}

fn toggle(name: &str) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::Toggle,
        default: Some(Value::Bool(false)),
    }
}

fn number(name: &str, v: f64) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::NumberValue,
        default: Some(Value::Number(v)),
    }
}

fn descriptor(
    name: &str,
    steps: &[(&str, StepKind)],
    variable_points: bool,
    options: Vec<OptionSpec>,
) -> Arc<Descriptor> {
    Arc::new(Descriptor {
        name: name.into(),
        steps: steps.iter().map(|(s, k)| ((*s).into(), *k)).collect(),
        variable_points,
        options,
        preselect_names: 0,
        cancel_on_empty_set: false,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    })
}

/// MEASURED `_CoilCmd.options` (Spiral puts `Flat` first).
fn coil_options(spiral: bool) -> Vec<OptionSpec> {
    let mut o = Vec::new();
    if spiral {
        o.push(mode("Flat"));
    }
    o.extend([
        mode("Vertical"),
        mode("AroundCurve"),
        OptionSpec {
            name: "Diameter/Radius".into(),
            kind: OptionKind::Enum(vec!["Radius".into(), "Diameter".into()]),
            default: Some(Value::Text("Radius".into())),
        },
        // MEASURED (help Helix): "Mode -- displays the setting currently in effect,
        // Turns | Pitch", so it shows `Mode=Turns`. ReverseTwist is a Yes/No toggle
        // shown `ReverseTwist=No` (DERIVED from the help's option wording; OURS until
        // measured on the reference).
        OptionSpec {
            name: "Mode".into(),
            kind: OptionKind::Enum(vec!["Turns".into(), "Pitch".into()]),
            default: Some(Value::Text("Turns".into())),
        },
        number("Turns", DEFAULT_TURNS),
        number("Pitch", 1.0),
        toggle("ReverseTwist"),
    ]);
    o
}

const HELIX_STEPS: [(&str, StepKind); 3] = [
    ("Start of axis:", StepKind::Point),
    ("End of axis:", StepKind::Point),
    ("Radius and start point:", StepKind::Distance),
];
const SPIRAL_STEPS: [(&str, StepKind); 4] = [
    ("Start of axis:", StepKind::Point),
    ("End of axis:", StepKind::Point),
    ("First radius and start point:", StepKind::Distance),
    ("Second radius:", StepKind::Distance),
];
const FOCUS_STEPS: [(&str, StepKind); 3] = [
    ("Parabola focus:", StepKind::Point),
    ("Parabola direction:", StepKind::Point),
    ("Parabola end:", StepKind::Point),
];
const VERTEX_STEPS: [(&str, StepKind); 3] = [
    ("Vertex:", StepKind::Point),
    ("Focus:", StepKind::Point),
    ("End:", StepKind::Point),
];

/// MEASURED `Parabola3PtCmd.steps` (ThroughPoint, Default order).
const P3PT_STEPS: [(&str, StepKind); 4] = [
    ("Parabola start:", StepKind::Point),
    ("Point on parabola:", StepKind::Point),
    ("Parabola end:", StepKind::Point),
    ("Parabola direction:", StepKind::Point),
];

/// `HyperbolaCmd._MODE_STEPS`, keyed by mode name, with pure_core's mode code.
const HYPERBOLA_MODES: [(&str, u32, [&str; 3]); 4] = [
    (
        "Default",
        narwhal_pure_core::conic_modes::HYPERBOLA_MODE_CENTER,
        ["Hyperbola center:", "Hyperbola focus:", "Hyperbola end:"],
    ),
    (
        "FromCoefficient",
        narwhal_pure_core::conic_modes::HYPERBOLA_MODE_FROM_COEFFICIENT,
        [
            "Hyperbola center:",
            "Hyperbola direction:",
            "Hyperbola end:",
        ],
    ),
    (
        "FromFoci",
        narwhal_pure_core::conic_modes::HYPERBOLA_MODE_FROM_FOCI,
        ["First focus:", "Second focus:", "Hyperbola end:"],
    ),
    (
        "FromVertex",
        narwhal_pure_core::conic_modes::HYPERBOLA_MODE_FROM_VERTEX,
        ["Hyperbola vertex:", "Hyperbola focus:", "Hyperbola end:"],
    ),
];

fn cm_center() -> u32 {
    narwhal_pure_core::conic_modes::HYPERBOLA_MODE_CENTER
}

fn enumerated(name: &str, choices: &[&str], default: &str) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind: OptionKind::Enum(choices.iter().map(|c| (*c).into()).collect()),
        default: Some(Value::Text(default.into())),
    }
}

/// `Parabola3PtCmd._refresh_steps`.
fn parabola3pt_steps(mode: &str, order: &str) -> Vec<(String, StepKind)> {
    if mode == "Focus" {
        return FOCUS_STEPS.iter().map(|(s, k)| ((*s).into(), *k)).collect();
    }
    let label = if mode == "Vertex" {
        "Vertex point:"
    } else {
        "Point on parabola:"
    };
    let (start, end, special) = ("Parabola start:", "Parabola end:", label);
    let mut steps: Vec<&str> = match order {
        "EndsFirst" => vec![start, end, special],
        "EndsLast" => vec![special, start, end],
        _ => vec![start, special, end],
    };
    if mode == "ThroughPoint" {
        steps.push("Parabola direction:");
    }
    steps
        .into_iter()
        .map(|s| (s.into(), StepKind::Point))
        .collect()
}

fn text_option<'a>(p: &'a Protocol, name: &str, default: &'a str) -> &'a str {
    match p.option_value(name) {
        Some(Value::Text(t)) => t.as_str(),
        _ => default,
    }
}

fn conic_net_error(e: narwhal_pure_core::conic_modes::ConicNetError) -> &'static str {
    use narwhal_pure_core::conic_modes::ConicNetError as E;
    match e {
        E::CoincidentEnds => "start and end must be different",
        E::InvalidThroughPoint => {
            "the through point must lie in the conic plane inside the control triangle"
        }
        E::HyperbolaEndOnAxis => "end must lie off the center-focus axis",
        E::InvalidInput => "invalid conic, parabola, or hyperbola inputs",
    }
}

/// `conics.make_rational_quadratic(p0, p1, p2, (1, w, 1))`: one exact rational Bezier.
fn rational_quadratic(p: [P3; 3], w: f64) -> NurbsCurve {
    let ws = [1.0, w, 1.0];
    NurbsCurve {
        order: 3,
        knots: vec![0.0, 0.0, 1.0, 1.0],
        cvs: (0..3)
            .flat_map(|i| [p[i][0] * ws[i], p[i][1] * ws[i], p[i][2] * ws[i], ws[i]])
            .collect(),
        rational: true,
    }
}

/// MEASURED InterpCrv option names; Knots choices spelled as the help spells them.
const KNOTS: [&str; 3] = ["Uniform", "Chord", "SqrtChrd"];

fn interp_options(close: bool) -> Vec<OptionSpec> {
    let mut v = vec![number("Degree", 3.0), enumerated("Knots", &KNOTS, "Chord")];
    if close {
        v.push(mode("Close"));
    }
    // OURS (#1703): EndTangent on the next-point prompts.
    v.push(mode("EndTangent"));
    v.push(mode("Undo"));
    v
}

/// Every InterpCrv option, so any of them parses whichever prompt shows.
fn interp_all_options() -> Vec<OptionSpec> {
    let mut v = interp_options(true);
    v.push(mode("StartTangent"));
    v
}

/// MEASURED (reference): the "Start of curve" prompt offers no Undo (there is no point
/// yet) and does offer StartTangent.
fn interp_start_options() -> Vec<OptionSpec> {
    vec![
        number("Degree", 3.0),
        enumerated("Knots", &KNOTS, "Chord"),
        mode("StartTangent"),
    ]
}

/// The running InterpCrv's (Degree, Knots style).
fn interp_settings(p: &Protocol) -> (i64, u8) {
    let degree = match p.option_value("Degree") {
        Some(Value::Number(d)) => *d as i64,
        _ => 3,
    };
    let style = match p.option_value("Knots") {
        Some(Value::Text(t)) => KNOTS.iter().position(|k| k == t).unwrap_or(1) as u8,
        _ => 1,
    };
    (degree, style)
}

fn set_interp_settings(p: &mut Protocol, degree: i64, style: u8) {
    p.set_option_value("Degree", Value::Number(degree as f64));
    p.set_option_value("Knots", Value::Text(KNOTS[style as usize].into()));
}

fn new_protocol(kind: Kind) -> Protocol {
    let desc = match kind {
        Kind::InterpCrv => descriptor(
            "InterpCrv",
            &[("Start of curve:", StepKind::Point)],
            true,
            interp_all_options(),
        ),
        Kind::Helix => descriptor("Helix", &HELIX_STEPS, false, coil_options(false)),
        Kind::Spiral => descriptor("Spiral", &SPIRAL_STEPS, false, coil_options(true)),
        Kind::Parabola => descriptor(
            "Parabola",
            &FOCUS_STEPS,
            false,
            vec![
                toggle("MarkFocus"),
                toggle("Half"),
                mode("Focus"),
                mode("Vertex"),
            ],
        ),
        // MEASURED `Parabola3PtCmd.options`.
        Kind::Parabola3Pt => descriptor(
            "Parabola3Pt",
            &P3PT_STEPS,
            false,
            vec![
                enumerated("Mode", &["Focus", "ThroughPoint", "Vertex"], "ThroughPoint"),
                enumerated(
                    "PickOrder",
                    &["Default", "EndsFirst", "EndsLast"],
                    "Default",
                ),
                toggle("MarkFocus"),
            ],
        ),
        // MEASURED `HyperbolaCmd.options`.
        Kind::Hyperbola => descriptor(
            "Hyperbola",
            &HYPERBOLA_MODES[0].2.map(|s| (s, StepKind::Point)),
            false,
            vec![
                mode("Default"),
                mode("FromCoefficient"),
                mode("FromFoci"),
                mode("FromVertex"),
                number("A", 1.0),
                number("B", 1.0),
                toggle("MarkFoci"),
                toggle("BothBranches"),
                toggle("ShowAsymptotes"),
            ],
        ),
        // The HandleCurve session owns its own protocol.
        Kind::HandleCurve => descriptor("HandleCurve", &[], false, Vec::new()),
    };
    let mut p = Protocol::new(desc);
    let _ = p.begin(&Context::default());
    p
}

/// Whether toggle option `n` is on.
fn on_opt(p: &Protocol, n: &str) -> bool {
    p.option_value(n) == Some(&Value::Bool(true))
}

/// The two asymptotes of a solved hyperbola, as segments through its center along
/// `a*axis +- b*side`, long enough to pass the branch end (reference help:
/// ShowAsymptotes). `side` is the in-plane direction from the branch's first control
/// point to its last.
fn hyperbola_asymptotes(
    sol: &narwhal_pure_core::conic_modes::HyperbolaModeSolution,
) -> [[P3; 2]; 2] {
    let o = sol.center;
    let d = [0, 1, 2].map(|i| sol.p2[i] - sol.p0[i]);
    let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-300);
    let side = d.map(|x| x / n);
    let reach = text::dist(o, sol.p2).max(sol.c) * 1.25;
    [1.0, -1.0].map(|sgn| {
        let dir = [0, 1, 2].map(|i| sol.a * sol.axis[i] + sgn * sol.b * side[i]);
        let m = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        let k = reach / m;
        [
            [0, 1, 2].map(|i| o[i] - k * dir[i]),
            [0, 1, 2].map(|i| o[i] + k * dir[i]),
        ]
    })
}

fn points(p: &Protocol) -> Vec<P3> {
    p.args
        .iter()
        .filter_map(|a| match a {
            Arg::Point(q) => Some(*q),
            _ => None,
        })
        .collect()
}

fn scalar(a: Option<&Arg>) -> Option<f64> {
    match a {
        Some(Arg::Number(v)) => Some(*v),
        _ => None,
    }
}

fn curve(order: usize, knots: Vec<f64>, cvs: &[P3]) -> NurbsCurve {
    NurbsCurve {
        order,
        knots,
        cvs: cvs.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
        rational: false,
    }
}

/// `interpolate._raise_native`'s messages for this module's codes, with the coincident
/// pair named as the Python wrapper reports it.
fn interp_error(points: &[P3], code: i32, closed: bool) -> String {
    let n = points.len();
    let pairs = if closed { n } else { n.saturating_sub(1) };
    if let Some(k) = (0..pairs).find(|&k| {
        let d = sub(points[(k + 1) % n], points[k]);
        dot(d, d).sqrt() <= 0.0
    }) {
        return if closed {
            format!(
                "points {k} and {} are coincident, so a closed curve through them is undefined; \
                 remove the duplicate",
                (k + 1) % n
            )
        } else {
            format!(
                "points {k} and {} are coincident, so a Chord parameterisation is undefined; \
                 remove the duplicate or use Uniform",
                k + 1
            )
        };
    }
    match code {
        -4 if closed => "the closed interpolation system is singular; the points are probably \
                         spaced too unevenly for this parameterisation"
            .into(),
        -4 => "the interpolation system is singular; the points are probably coincident or \
               collinear in a way this parameterisation cannot express"
            .into(),
        -3 => "interpolation exceeds the native size or degree limit (2048)".into(),
        _ => "native interpolation refused invalid or non-finite input".into(),
    }
}

/// `bridge.make_interpolated_curve(points, 3, closed=...)` (Chord knots): the exact cubic
/// THROUGH the points, openNURBS knots (the full vector's ends dropped).
pub(super) fn interpolated(points: &[P3], closed: bool) -> Result<NurbsCurve, String> {
    interpolated_with(points, closed, 3, 1)
}

/// Why InterpCrv cannot build `degree` (closed or open), or None when it can.
fn degree_refusal(degree: i64, closed: bool) -> Option<String> {
    if degree < 1 {
        return Some(format!(
            "InterpCrv: Degree must be at least 1 (got {degree})"
        ));
    }
    if degree % 2 == 0 {
        return Some(format!(
            "InterpCrv: Degree {degree} is not implemented yet; the exact interpolation \
             builds odd degrees only"
        ));
    }
    if closed && degree != 3 {
        return Some(format!(
            "InterpCrv: a closed curve at Degree {degree} is not implemented yet; closed \
             curves are built at Degree 3"
        ));
    }
    None
}

/// InterpCrv with StartTangent / EndTangent (#1703): the exact open interpolant whose end
/// derivatives point along `tangents` (`interpolate::solve_open_tangents`). A closed curve
/// or a degree under 3 with a tangent is refused by name.
fn tangent_interpolated(
    points: &[P3],
    closed: bool,
    degree: i64,
    style: u8,
    tangents: [Option<P3>; 2],
) -> Result<NurbsCurve, String> {
    use narwhal_pure_core::interpolate as ip;
    if let Some(e) = degree_refusal(degree, closed) {
        return Err(e);
    }
    if closed {
        return Err(
            "InterpCrv: a closed curve with StartTangent or EndTangent is not \
                    implemented yet"
                .into(),
        );
    }
    if degree < 3 {
        return Err(format!(
            "InterpCrv: StartTangent and EndTangent need Degree 3 or more (got {degree})"
        ));
    }
    let (ctrl, knots, p) =
        ip::solve_open_tangents(points, degree as usize, style, tangents[0], tangents[1])
            .map_err(|c| interp_error(points, c, false))?;
    Ok(curve(p + 1, knots[1..knots.len() - 1].to_vec(), &ctrl))
}

/// InterpCrv's Degree and Knots (0 Uniform, 1 Chord, 2 SqrtChrd). Even degrees and closed
/// curves at a degree other than 3 are refused by name: the exact solver does not build them.
fn interpolated_with(
    points: &[P3],
    closed: bool,
    degree: i64,
    style: u8,
) -> Result<NurbsCurve, String> {
    use narwhal_pure_core::interpolate as ip;
    if let Some(e) = degree_refusal(degree, closed) {
        return Err(e);
    }
    let r = if closed {
        let pts = ip::normalize_closed_polyline(points);
        ip::solve_closed(pts, style).map_err(|c| interp_error(pts, c, true))
    } else {
        ip::solve_open(points, degree as usize, style).map_err(|c| interp_error(points, c, false))
    };
    let (ctrl, knots, p) = r?;
    Ok(curve(p + 1, knots[1..knots.len() - 1].to_vec(), &ctrl))
}

/// `parabola_from_focus_net` / `parabola_from_vertex_net`: the exact quadratic, its vertex
/// and focus.
fn parabola(pts: &[P3], vertex_first: bool, half: bool) -> Result<(NurbsCurve, P3, P3), String> {
    use narwhal_pure_core::conic_modes as cm;
    let r = if vertex_first {
        cm::parabola_from_vertex_net(pts[0], pts[1], pts[2], half)
    } else {
        cm::parabola_from_focus_net(pts[0], pts[1], pts[2], half)
    };
    let s = r.map_err(|e| {
        match e {
            cm::ConicNetError::CoincidentEnds => "start and end must be different",
            cm::ConicNetError::InvalidThroughPoint => {
                "the through point must lie in the conic plane inside the control triangle"
            }
            cm::ConicNetError::HyperbolaEndOnAxis => "end must lie off the center-focus axis",
            cm::ConicNetError::InvalidInput => "invalid conic, parabola, or hyperbola inputs",
        }
        .to_string()
    })?;
    let m = s.meta;
    Ok((
        NurbsCurve {
            order: 3,
            knots: s.knots.to_vec(),
            cvs: s.homogeneous.to_vec(),
            rational: s.is_rational,
        },
        [m[0], m[1], m[2]],
        [m[3], m[4], m[5]],
    ))
}

impl Running {
    fn name(&self) -> &'static str {
        NAMES
            .iter()
            .find(|(_, k)| *k == self.kind)
            .expect("named")
            .0
    }

    fn coil(&self) -> bool {
        matches!(self.kind, Kind::Helix | Kind::Spiral)
    }

    /// The radius step indices (`_radius_step_indices`); AroundCurve's "Select
    /// curve:" step moves them from 2 (Spiral: 2, 3) to 1 (Spiral: 1, 2).
    fn radius_steps(&self) -> &'static [usize] {
        match (self.kind, self.coil.around) {
            (Kind::Helix, true) => &[1],
            (Kind::Helix, false) => &[2],
            (Kind::Spiral, true) => &[1, 2],
            (Kind::Spiral, false) => &[2, 3],
            _ => &[],
        }
    }

    /// `_CoilCmd._radius_step_index`: the first radius step (1 under AroundCurve).
    fn first_radius_step(&self) -> usize {
        if self.coil.around {
            1
        } else {
            2
        }
    }

    /// `_StickySizeMixin._sticky_key`: the step whose `<default>` shows, while it is the
    /// command's own (not the Diameter / Vertical replacement).
    fn sticky_key(&self, sticky: &Sticky) -> Option<f64> {
        let i = self.proto.step_index;
        if self.proto.has_pending_option() || !self.coil() {
            return None;
        }
        let own = match self.kind {
            Kind::Helix => HELIX_STEPS.get(i).map(|s| s.0),
            _ => SPIRAL_STEPS.get(i).map(|s| s.0),
        };
        let label = self.proto.steps().get(i).map(|s| s.0.as_str());
        if own.is_none() || label != own {
            return None;
        }
        match (self.kind, i) {
            (Kind::Helix, 2) => Some(sticky.helix),
            (Kind::Spiral, 2) => Some(sticky.spiral[0]),
            (Kind::Spiral, 3) => Some(sticky.spiral[1]),
            _ => None,
        }
    }

    fn prompt(&self, sticky: &Sticky) -> String {
        match self.kind {
            Kind::HandleCurve => self
                .hc
                .as_ref()
                .map(|s| s.current_prompt())
                .unwrap_or_default(),
            Kind::InterpCrv => {
                if self.proto.has_pending_option() {
                    return self.proto.prompt();
                }
                // OURS prompts (#1703).
                match self.asking_tangent {
                    Some(0) => return "Start direction:".into(),
                    Some(_) => return "End direction:".into(),
                    None => {}
                }
                // MEASURED `_curve_point_prompt` / `_close_gated_prompt`.
                let n = self.proto.args.len() + 1;
                let base = match n {
                    1 => "Start of curve:",
                    2 => "Next point:",
                    _ => "Next point. Press Enter when done:",
                };
                let options = if n == 1 {
                    interp_start_options()
                } else {
                    interp_options(n > 3)
                };
                let mut p = Protocol::new(descriptor(
                    "InterpCrv",
                    &[("Start of curve:", StepKind::Point)],
                    true,
                    options,
                ));
                let _ = p.begin(&Context::default());
                let (degree, style) = interp_settings(&self.proto);
                set_interp_settings(&mut p, degree, style);
                p.prompt_with_base(Some(base))
            }
            _ => {
                let base = self.proto.prompt();
                let Some(value) = self.sticky_key(sticky) else {
                    return base;
                };
                let i = self.proto.step_index;
                let label = self.proto.steps()[i].0.trim_end_matches(':').to_string();
                match base.strip_prefix(&label) {
                    Some(rest) => format!("{label} <{value:.3}>{rest}"),
                    None => base,
                }
            }
        }
    }

    /// `_CoilCmd._axis_end` (Vertical: the axis length along the CPlane normal).
    fn axis(&self, cplane: &CPlane) -> Option<(P3, P3)> {
        let start = match self.proto.args.first()? {
            Arg::Point(p) => *p,
            _ => return None,
        };
        match self.proto.args.get(1)? {
            Arg::Point(p) => Some((start, *p)),
            Arg::Number(l) => {
                let z = cplane.z;
                Some((start, [0, 1, 2].map(|i| start[i] + l * z[i])))
            }
            _ => None,
        }
    }

    fn radius(&self, v: f64) -> Result<f64, String> {
        self.radius_with(v, self.coil.diameter)
    }

    /// `_CoilCmd._radius` under an explicit Diameter/Radius mode (`_around_size_modes`
    /// records the mode in force per radius step).
    fn radius_with(&self, v: f64, diameter: bool) -> Result<f64, String> {
        let r = if diameter { v / 2.0 } else { v };
        if r <= 0.0 {
            return Err("Radius must be greater than zero".into());
        }
        Ok(r)
    }

    fn turns(&self, axis_length: f64) -> Result<f64, String> {
        let num = |n: &str, d: f64| match self.proto.option_value(n) {
            Some(Value::Number(v)) => *v,
            _ => d,
        };
        if self.coil.pitch_mode {
            let pitch = num("Pitch", 0.0);
            if pitch <= 0.0 {
                return Err("Pitch must be greater than zero".into());
            }
            return Ok(axis_length / pitch);
        }
        let turns = num("Turns", DEFAULT_TURNS);
        if turns <= 0.0 {
            return Err("Turns must be greater than zero".into());
        }
        Ok(turns)
    }
}

/// `_CoilCmd._radial_direction`: the picked start point's direction (reference help:
/// "Pick the first radius and start point"), else the CPlane X (else Y) axis, with its
/// axial part removed.
fn radial_direction(cplane: &CPlane, start: P3, end: P3, pick: Option<P3>) -> Result<P3, String> {
    let axis = sub(end, start);
    let sq = dot(axis, axis);
    let picked = pick.map(|q| sub(q, start));
    for d in picked.into_iter().chain([cplane.x, cplane.y]) {
        let k = dot(d, axis) / sq;
        let p = [0, 1, 2].map(|i| d[i] - axis[i] * k);
        if dot(p, p) > 1e-20 {
            return Ok(p);
        }
    }
    Err("the axis has no usable radial direction".into())
}

/// `native_coil.plan`: the tolerance-qualified cubic helix / spiral and its deviation.
#[allow(clippy::too_many_arguments)]
fn coil_curve(
    start: P3,
    end: P3,
    radial: P3,
    r0: f64,
    r1: f64,
    turns: f64,
    reverse: bool,
    flat: bool,
) -> Result<(NurbsCurve, f64), String> {
    let finite = [r0, r1, turns].iter().all(|v| v.is_finite());
    if !finite || turns <= 0.0 || turns > 1000.0 {
        return Err("coil parameters must be finite; turns and tolerance must be positive".into());
    }
    let (poles, knots, dev) = narwhal_pure_core::coil::coil_curve(
        start, end, radial, r0, r1, turns, reverse, TOLERANCE, flat,
    )
    .map_err(|c| {
        if c == -4 {
            "requested coil tolerance was not achieved".to_string()
        } else {
            "axis and radial direction must be non-zero".to_string()
        }
    })?;
    Ok((curve(4, knots, &poles), dev))
}

/// The spine's evaluation helpers: start point, start tangent (the raw derivative,
/// as `TangentAt(T0)`) and end point (`_prepare_around_curve`'s three curve reads).
fn spine_eval(spine: &Spine) -> Option<(P3, P3, P3)> {
    let n = narwhal_pure_core::nearest::Nurbs::new(
        spine.order,
        &spine.knots,
        &spine.cvs,
        spine.rational,
    )?;
    let (t0, t1) = n.domain();
    let [p0, d0, _] = n.derivatives(t0);
    let p1 = n.point(t1);
    if p0
        .iter()
        .chain(d0.iter())
        .chain(p1.iter())
        .any(|v| !v.is_finite())
    {
        return None;
    }
    Some((p0, d0, p1))
}

/// `_CoilCmd._record_around_radial_pick`: a picked point near the spine gives the
/// initial radial hint (its component perpendicular to the start tangent) and a
/// radius (that component's length, else the full distance). Returns
/// `(hint, projected_radius)`; `(None, None)` when the spine cannot be evaluated.
fn around_pick(spine: &Spine, pick: P3) -> (Option<P3>, Option<f64>) {
    let Some((start, tan, _)) = spine_eval(spine) else {
        return (None, None);
    };
    let delta = sub(pick, start);
    let t_sq = dot(tan, tan);
    if t_sq > 1e-24 {
        let k = dot(delta, tan) / t_sq;
        let proj = [0, 1, 2].map(|j| delta[j] - tan[j] * k);
        let psq = dot(proj, proj);
        if psq > 1e-20 {
            return (Some(proj), Some(psq.sqrt()));
        }
    }
    (None, Some(text::dist(start, pick)))
}

/// One raw call's outputs, mirroring `native_coil.plan_around_curve`'s buffers.
struct AroundRaw {
    code: i32,
    poles: Vec<f64>,
    knots: Vec<f64>,
    out_poles: u64,
    out_knots: u64,
    out_spans: u64,
    dev: f64,
    spine_len: f64,
    turns: f64,
    reason: u32,
}

#[allow(clippy::too_many_arguments)]
fn around_invoke(
    spine: &Spine,
    radial: &P3,
    r0: f64,
    r1: f64,
    turns_or_pitch: f64,
    use_pitch: bool,
    reverse: bool,
    tolerance: f64,
    pole_cap: usize,
    knot_cap: usize,
) -> AroundRaw {
    let mut poles = vec![0.0; pole_cap];
    let mut knots = vec![0.0; knot_cap];
    let (mut out_poles, mut out_knots, mut out_spans) = (0u64, 0u64, 0u64);
    let (mut dev, mut spine_len, mut turns) = (0f64, 0f64, 0f64);
    let mut reason = 0u32;
    // SAFETY: the input spans are readable and the output spans writable for their
    // declared capacities; the owned buffers do not overlap each other or the inputs.
    let code = unsafe {
        narwhal_pure_core::coil::narwhal_pure_core_coil_around_curve_plan(
            spine.order,
            spine.knots.as_ptr(),
            spine.knots.len(),
            spine.cvs.as_ptr(),
            // The FFI counts CVs, not floats: the cvs are stride-4 homogeneous.
            spine.cvs.len() / 4,
            u8::from(spine.rational),
            radial.as_ptr(),
            r0,
            r1,
            turns_or_pitch,
            u8::from(use_pitch),
            u8::from(reverse),
            tolerance,
            poles.as_mut_ptr(),
            pole_cap,
            knots.as_mut_ptr(),
            knot_cap,
            &mut out_poles,
            &mut out_knots,
            &mut out_spans,
            &mut dev,
            &mut spine_len,
            &mut turns,
            &mut reason,
        )
    };
    AroundRaw {
        code,
        poles,
        knots,
        out_poles,
        out_knots,
        out_spans,
        dev,
        spine_len,
        turns,
        reason,
    }
}

/// `native_coil.plan_around_curve` (the same Rust planner): pure_core's
/// rotation-minimizing around-curve coil. Exact NURBS -- cubic C1 poles with
/// openNURBS knots, deviation-qualified against the analytic locus; never a mesh.
#[allow(clippy::too_many_arguments)]
fn around_curve(
    spine: &Spine,
    radial: P3,
    r0: f64,
    r1: f64,
    turns_or_pitch: f64,
    use_pitch: bool,
    reverse: bool,
    tolerance: f64,
) -> Result<(NurbsCurve, f64, f64, f64), String> {
    // Output capacities, pre-computed exactly as native_coil.plan_around_curve does.
    let max_spans = if !use_pitch
        && turns_or_pitch.is_finite()
        && turns_or_pitch > 0.0
        && turns_or_pitch <= MAX_AROUND_TURNS
    {
        (turns_or_pitch * MAX_AROUND_SPANS_PER_TURN)
            .ceil()
            .max(16.0) as usize
    } else {
        1024
    };
    let mut pole_cap = 3 * (3 * max_spans + 1);
    let mut knot_cap = 3 * max_spans + 3;
    let mut raw = around_invoke(
        spine,
        &radial,
        r0,
        r1,
        turns_or_pitch,
        use_pitch,
        reverse,
        tolerance,
        pole_cap,
        knot_cap,
    );
    if raw.code == -3 && raw.out_poles > 0 && raw.out_knots > 0 {
        // ERR_SIZE: the planner reports the capacities it needs; retry once, as
        // native_coil.plan_around_curve does.
        pole_cap = raw.out_poles as usize;
        knot_cap = raw.out_knots as usize;
        raw = around_invoke(
            spine,
            &radial,
            r0,
            r1,
            turns_or_pitch,
            use_pitch,
            reverse,
            tolerance,
            pole_cap,
            knot_cap,
        );
    }
    // native_coil's reason mapping (the ValueError texts).
    let message = match raw.reason {
        1 => "around-curve coil parameters must be finite; radii, turns and tolerance must be positive",
        2 => "spine curve is degenerate or has zero length",
        3 => "spine start tangent and radial direction must not be parallel",
        4 => "requested coil tolerance was not achieved",
        5 => "around-curve coil arithmetic could not resolve a finite curve",
        _ => "",
    };
    if (raw.code == -2 || raw.code == -4) && (1..=5).contains(&raw.reason) {
        if raw.code != if raw.reason == 4 { -4 } else { -2 } {
            return Err(
                "required around-curve coil native planner returned an invalid reason".into(),
            );
        }
        return Err(message.into());
    }
    let invalid = "required around-curve coil native planner returned an invalid plan";
    let (np, nk) = (raw.out_poles as usize, raw.out_knots as usize);
    // native_coil's invalid-plan sanity checks.
    if raw.code != 0
        || raw.reason != 0
        || np > pole_cap
        || nk > knot_cap
        || np < 12
        || np % 3 != 0
        || nk != np / 3 + 2
        || raw.out_spans < 1
        || np != 3 * (3 * raw.out_spans as usize + 1)
        || !raw.dev.is_finite()
        || !(0.0..=tolerance).contains(&raw.dev)
        || !raw.spine_len.is_finite()
        || raw.spine_len <= 0.0
        || !raw.turns.is_finite()
        || raw.turns <= 0.0
        || raw.poles[..np].iter().any(|v| !v.is_finite())
        || raw.knots[..nk].iter().any(|v| !v.is_finite())
    {
        return Err(invalid.into());
    }
    // native_coil also checks the knots are sorted with clamped ends.
    let used = &raw.knots[..nk];
    if used.windows(2).any(|w| w[1] < w[0]) || used[..3] != [0.0; 3] || used[nk - 3..] != [1.0; 3] {
        return Err(invalid.into());
    }
    let poles: Vec<P3> = raw.poles[..np]
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    Ok((
        curve(4, raw.knots[..nk].to_vec(), &poles),
        raw.dev,
        raw.spine_len,
        raw.turns,
    ))
}

fn cubic_bezier(c: &[P3], t: f64) -> P3 {
    let s = 1.0 - t;
    let w = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
    [0, 1, 2].map(|k| (0..4).map(|i| w[i] * c[i][k]).sum())
}

impl App {
    fn curve3_cplane(&self) -> CPlane {
        let [origin, x, y, z] = self.scene.camera().cplane;
        CPlane { origin, x, y, z }
    }

    /// Starts one of this module's commands by name.
    pub(super) fn curve3_command(&mut self, word: &str) -> Option<Changed> {
        let word = word.trim_start_matches(['_', '-']);
        let &(name, kind) = NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(word))?;
        self.hud.cmd.set_last(name);
        if let Err(e) = self.ensure_authority() {
            self.hud.cmd.message(format!("{name}: {e}"));
            return Some(quiet());
        }
        let mut r = Running {
            kind,
            proto: new_protocol(kind),
            hc: None,
            hc_request: 0,
            coil: Coil {
                last_turns: DEFAULT_TURNS,
                last_pitch: 1.0,
                ..Default::default()
            },
            vertex: false,
            hyperbola: cm_center(),
            tangents: [None; 2],
            asking_tangent: None,
            start_tangent_next: false,
        };
        if kind == Kind::InterpCrv {
            let (degree, style) = self.crv3_sticky.interp;
            set_interp_settings(&mut r.proto, degree, style);
        }
        if kind == Kind::HandleCurve {
            match hcs::HandleCurveSessionV1::new(0, false, false, TOLERANCE) {
                Ok((s, _)) => r.hc = Some(s),
                Err(_) => {
                    self.hud.cmd.message("HandleCurve: unable to start");
                    return Some(quiet());
                }
            }
        }
        self.crv3 = Some(r);
        self.curve3_ask();
        Some(quiet())
    }

    fn curve3_ask(&mut self) {
        let Some(r) = &self.crv3 else { return };
        let text = r.prompt(&self.crv3_sticky);
        self.post_ask(text);
    }

    fn curve3_end(&mut self, msg: Option<String>, changed: bool) -> Changed {
        self.crv3 = None;
        if let Some(m) = msg.filter(|m| !m.is_empty()) {
            self.hud.cmd.message(m);
        }
        self.sync();
        if changed {
            edited()
        } else {
            quiet()
        }
    }

    fn curve3_say(&mut self, msg: Option<String>) -> Changed {
        if let Some(m) = msg.filter(|m| !m.is_empty()) {
            self.hud.cmd.message(m);
        }
        self.curve3_ask();
        quiet()
    }

    pub(super) fn curve3_cancel(&mut self) -> Changed {
        if let Some(r) = self.crv3.as_ref() {
            if r.kind == Kind::HandleCurve {
                return self.curve3_end(Some("HandleCurve cancelled".into()), false);
            }
        }
        let name = self.crv3.as_ref().map(Running::name).unwrap_or_default();
        self.curve3_end(Some(format!("{name} cancelled")), false)
    }

    pub(super) fn curve3_click(&mut self, x: f64, y: f64) -> Changed {
        // AroundCurve's "Select curve:" step: a viewport click picks the rail object
        // -- the same convention the runner's Objects branch uses.
        let picked = self
            .crv3
            .as_ref()
            .is_some_and(|r| r.coil.around && r.proto.step_index == 0)
            .then(|| self.pick_object(x, y))
            .flatten();
        if let Some(k) = picked {
            if !self.scene.selected.contains(&k) {
                self.scene.selected.push(k);
                self.scene.selected.sort_unstable();
            }
            let name = self.scene.doc.objects[k as usize].id_string();
            return self.curve3_select_curve(&name);
        }
        match self.snapped(x, y) {
            Some(s) => {
                self.hud
                    .cmd
                    .message(format!("> {}", super::world_pick_text(s.point)));
                self.curve3_point(s.point)
            }
            None => Changed::default(),
        }
    }

    /// Adds `geometry` named `base<n>` (in order) on the current layer as ONE record.
    fn curve3_add(&mut self, items: Vec<(&str, Geometry)>) -> Result<Vec<String>, String> {
        let mut attrs = Vec::new();
        let mut geometry = Vec::new();
        for (base, g) in items {
            attrs.extend(self.history.named(base, [None]));
            geometry.push(g);
        }
        let names: Vec<String> = attrs.iter().filter_map(|a| a.name.clone()).collect();
        self.history.set_new_attrs(attrs, Vec::new());
        self.history
            .add_all(&mut self.scene.doc, geometry, crate::edit::DEFAULT_COLOR)?;
        self.scene.rebuild();
        Ok(names)
    }

    /// A located point: a click, or a typed point already parsed.
    fn curve3_point(&mut self, q: P3) -> Changed {
        let cplane = self.curve3_cplane();
        let r = self.crv3.as_mut().expect("running");
        match r.kind {
            Kind::HandleCurve => self.curve3_handle(hcs::SessionInputV1::Point(q)),
            Kind::InterpCrv => {
                if r.proto.has_pending_option() {
                    return quiet();
                }
                r.proto.args.push(Arg::Point(q));
                self.curve3_after_interp_point()
            }
            Kind::Helix | Kind::Spiral => {
                let i = r.proto.step_index;
                if r.proto.has_pending_option() {
                    return quiet();
                }
                if r.coil.around {
                    // AroundCurve: the radius steps measure from the spine ends, and
                    // the first radius pick also orients the radial hint. A click at
                    // the "Select curve:" step is an object pick (`curve3_click`).
                    if !r.radius_steps().contains(&i) {
                        return quiet();
                    }
                    let first = r.first_radius_step();
                    r.coil.around_size[i - 1] = Some(r.coil.diameter);
                    let locked = r.coil.locked;
                    let outcome = r.coil.spine.as_ref().and_then(|spine| {
                        let eval = spine_eval(spine)?;
                        let (value, hint) = if i == first {
                            let (hint, proj) = around_pick(spine, q);
                            (
                                locked.unwrap_or_else(|| {
                                    proj.unwrap_or_else(|| text::dist(eval.0, q))
                                }),
                                hint,
                            )
                        } else {
                            (locked.unwrap_or_else(|| text::dist(eval.2, q)), None)
                        };
                        Some((value, hint))
                    });
                    let Some((value, hint)) = outcome else {
                        return quiet();
                    };
                    r.coil.locked = None;
                    if let Some(h) = hint {
                        r.coil.hint = Some(h);
                    }
                    let step = r.proto.advance_arg(Arg::Number(value));
                    return self.curve3_step(step.next, step.message);
                }
                // Vertical's axis-length step: the pick's height along the normal.
                if i == 1 && r.coil.vertical {
                    let start = points(&r.proto)[0];
                    let l = dot(sub(q, start), cplane.z);
                    let step = r.proto.advance_arg(Arg::Number(l));
                    return self.curve3_step(step.next, step.message);
                }
                if r.radius_steps().contains(&i) {
                    if i == r.first_radius_step() {
                        r.coil.start_pick = Some(q);
                    }
                    // A pick commits a locked typed radius (MEASURED #068 item 2).
                    if let Some(v) = r.coil.locked.take() {
                        let step = r.proto.advance_arg(Arg::Number(v));
                        return self.curve3_step(step.next, step.message);
                    }
                    let Some((start, end)) = r.axis(&cplane) else {
                        return quiet();
                    };
                    // `_distance_base`: the axis start (Spiral's second radius: the end).
                    let base = if r.kind == Kind::Spiral && i == 3 {
                        end
                    } else {
                        start
                    };
                    let step = r.proto.advance_arg(Arg::Number(text::dist(base, q)));
                    return self.curve3_step(step.next, step.message);
                }
                match r.proto.feed_point(q) {
                    Some(step) => self.curve3_step(step.next, step.message),
                    None => quiet(),
                }
            }
            Kind::Parabola | Kind::Parabola3Pt | Kind::Hyperbola => match r.proto.feed_point(q) {
                Some(step) => self.curve3_step(step.next, step.message),
                None => quiet(),
            },
        }
    }

    /// After InterpCrv gained a point: autoclose on the start point (MEASURED
    /// `Command.on_point`: at least three other points, within the tolerance).
    fn curve3_after_interp_point(&mut self) -> Changed {
        let r = self.crv3.as_mut().expect("running");
        if let Some(which) = r.asking_tangent.take() {
            // The point just given is the direction point, not a curve point.
            let Some(Arg::Point(q)) = r.proto.args.pop() else {
                return self.curve3_say(None);
            };
            let pts = points(&r.proto);
            let anchor = if which == 0 {
                pts[0]
            } else {
                pts[pts.len() - 1]
            };
            let d = sub(q, anchor);
            if dot(d, d) == 0.0 {
                r.asking_tangent = Some(which);
                return self.curve3_say(Some(
                    "InterpCrv: the direction point is on the curve point; pick another".into(),
                ));
            }
            r.tangents[which] = Some(d);
            if which == 1 {
                return self.curve3_interp(pts, false);
            }
            return self.curve3_say(None);
        }
        if r.start_tangent_next && r.proto.args.len() == 1 {
            r.start_tangent_next = false;
            r.asking_tangent = Some(0);
            return self.curve3_say(None);
        }
        let pts = points(&r.proto);
        if pts.len() >= 4 && text::dist(pts[pts.len() - 1], pts[0]) <= TOLERANCE {
            let mut unique = pts.clone();
            unique.pop();
            return self.curve3_interp(unique, true);
        }
        self.curve3_ask();
        quiet()
    }

    fn curve3_interp(&mut self, pts: Vec<P3>, closed: bool) -> Changed {
        if pts.len() < 2 {
            return self.curve3_end(Some("Need at least 2 points".into()), false);
        }
        let r = self.crv3.as_ref().expect("running");
        let (degree, style) = interp_settings(&r.proto);
        let tangents = r.tangents;
        let built = if tangents == [None; 2] {
            interpolated_with(&pts, closed, degree, style)
        } else {
            tangent_interpolated(&pts, closed, degree, style, tangents)
        };
        match built {
            Err(e) => self.curve3_end(Some(e), false),
            Ok(c) => match self.curve3_add(vec![("InterpCrv", Geometry::Curve(c))]) {
                Ok(n) => self.curve3_end(Some(format!("Created {}", n[0])), true),
                Err(e) => self.curve3_end(Some(format!("InterpCrv: {e}")), false),
            },
        }
    }

    /// `_CoilCmd._feed_objects_step` for AroundCurve's "Select curve:" step: a typed
    /// object id or the first selected object; the object must be a curve. OURS: the
    /// native host resolves objects by `id_string()` (the runner's pick convention);
    /// the reference help does not document the native naming.
    fn curve3_select_curve(&mut self, text: &str) -> Changed {
        let name: Option<String> = if text.is_empty() {
            self.selection_names().first().cloned()
        } else {
            Some(text.to_string())
        };
        let Some(name) = name else {
            let cmd = self.crv3.as_ref().map(Running::name).unwrap_or_default();
            return self.curve3_say(Some(format!(
                "{cmd}: no curve selected -- select a curve, then press Enter"
            )));
        };
        let Some(obj) = self
            .scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
        else {
            let cmd = self.crv3.as_ref().map(Running::name).unwrap_or_default();
            return self.curve3_say(Some(format!("{cmd}: no curve named {}", text::repr(&name))));
        };
        let curve = match &obj.geometry {
            Geometry::Curve(c) => c.clone(),
            _ => {
                let cmd = self.crv3.as_ref().map(Running::name).unwrap_or_default();
                return self.curve3_say(Some(format!(
                    "{cmd}: {name} is not a curve -- select a curve"
                )));
            }
        };
        let r = self.crv3.as_mut().expect("running");
        r.coil.spine = Some(Spine {
            order: curve.order,
            knots: curve.knots,
            cvs: curve.cvs,
            rational: curve.rational,
        });
        let step = r.proto.advance_arg(Arg::Text(name));
        self.curve3_step(step.next, step.message)
    }

    /// A protocol step's outcome for the fixed-step commands.
    fn curve3_step(&mut self, next: Next, message: Option<String>) -> Changed {
        match next {
            Next::Execute => self.curve3_execute(),
            Next::Finish | Next::Done => self.curve3_end(message, false),
            Next::Continue => {
                // MEASURED #068 item 8: a Helix axis end ON its start ends silently.
                let r = self.crv3.as_ref().expect("running");
                if r.kind == Kind::Helix && !r.coil.vertical && r.proto.step_index == 2 {
                    let p = points(&r.proto);
                    if p.len() == 2 && text::dist(p[0], p[1]) <= 1e-12 {
                        return self.curve3_end(None, false);
                    }
                }
                self.curve3_say(message)
            }
        }
    }

    fn curve3_execute(&mut self) -> Changed {
        let cplane = self.curve3_cplane();
        let r = self.crv3.as_ref().expect("running");
        let name = r.name();
        match r.kind {
            Kind::Parabola => {
                let pts = points(&r.proto);
                let half = r.proto.option_value("Half") == Some(&Value::Bool(true));
                let mark = r.proto.option_value("MarkFocus") == Some(&Value::Bool(true));
                let (c, vertex, focus) = match parabola(&pts, r.vertex, half) {
                    Ok(v) => v,
                    Err(e) => return self.curve3_end(Some(format!("Parabola: {e}")), false),
                };
                let length = narwhal_pure_core::arclength::nurbs_curve_length(
                    c.order, &c.knots, &c.cvs, c.rational,
                )
                .unwrap_or(f64::NAN);
                let mut items = vec![("Parabola", Geometry::Curve(c))];
                if mark {
                    items.push(("Point", Geometry::Point(focus)));
                }
                if let Err(e) = self.curve3_add(items) {
                    return self.curve3_end(Some(format!("Parabola: {e}")), false);
                }
                // MEASURED (research_preview_14 P49): six significant figures.
                let msg = format!(
                    "Focus to vertex distance = {}, length = {}",
                    py_format_g(text::dist(focus, vertex)),
                    py_format_g(length)
                );
                self.curve3_end(Some(msg), true)
            }
            Kind::Parabola3Pt => {
                use narwhal_pure_core::conic_modes as cm;
                let pts = points(&r.proto);
                let mode = text_option(&r.proto, "Mode", "ThroughPoint");
                let mark = r.proto.option_value("MarkFocus") == Some(&Value::Bool(true));
                let built = if mode == "Focus" {
                    cm::parabola_from_focus_net(pts[0], pts[1], pts[2], false)
                } else {
                    let (start, special, end) = match text_option(&r.proto, "PickOrder", "Default")
                    {
                        "EndsFirst" => (pts[0], pts[2], pts[1]),
                        "EndsLast" => (pts[1], pts[0], pts[2]),
                        _ => (pts[0], pts[1], pts[2]),
                    };
                    if mode == "ThroughPoint" {
                        cm::parabola_through_direction_net(start, special, end, pts[3])
                    } else {
                        cm::parabola_from_three_net(start, end, special)
                    }
                };
                let s = match built {
                    Ok(s) => s,
                    Err(e) => {
                        let msg = format!("Parabola3Pt: {}", conic_net_error(e));
                        return self.curve3_end(Some(msg), false);
                    }
                };
                let c = NurbsCurve {
                    order: 3,
                    knots: s.knots.to_vec(),
                    cvs: s.homogeneous.to_vec(),
                    rational: s.is_rational,
                };
                let mut items = vec![("Parabola", Geometry::Curve(c))];
                if mark {
                    items.push(("Point", Geometry::Point([s.meta[3], s.meta[4], s.meta[5]])));
                }
                match self.curve3_add(items) {
                    Ok(n) => {
                        let msg = format!("Created {} (exact quadratic)", n[0]);
                        self.curve3_end(Some(msg), true)
                    }
                    Err(e) => self.curve3_end(Some(format!("Parabola3Pt: {e}")), false),
                }
            }
            Kind::Hyperbola => {
                use narwhal_pure_core::conic_modes as cm;
                let p = points(&r.proto);
                let num = |n: &str| match r.proto.option_value(n) {
                    Some(Value::Number(v)) => *v,
                    _ => 1.0,
                };
                let on = |n: &str| r.proto.option_value(n) == Some(&Value::Bool(true));
                let (both, mark) = (on("BothBranches"), on("MarkFoci"));
                let sol = match cm::solve_hyperbola_mode(
                    r.hyperbola,
                    p[0],
                    p[1],
                    p[2],
                    num("A"),
                    num("B"),
                ) {
                    Ok(s) => s,
                    // MEASURED (#71 item 6): Default's end on the axis returns silently.
                    Err(cm::HyperbolaModeError::EndOnAxis) if r.hyperbola == cm_center() => {
                        return self.curve3_end(None, false)
                    }
                    Err(e) => {
                        let m = match e {
                            cm::HyperbolaModeError::EndOnAxis => {
                                "end must lie off the hyperbola axis"
                            }
                            cm::HyperbolaModeError::Degenerate => {
                                "picks do not define a finite hyperbola (check coincident \
                                     points or axis)"
                            }
                            cm::HyperbolaModeError::InvalidInput => {
                                "invalid hyperbola inputs (A and B coefficients must be \
                                     positive)"
                            }
                        };
                        return self.curve3_end(Some(format!("Hyperbola: {m}")), false);
                    }
                };
                let mut items = vec![(
                    "Hyperbola",
                    Geometry::Curve(rational_quadratic([sol.p0, sol.p1, sol.p2], sol.weight)),
                )];
                if both {
                    let o = sol.center;
                    let refl = |q: P3| [0, 1, 2].map(|i| 2.0 * o[i] - q[i]);
                    items.push((
                        "Hyperbola",
                        Geometry::Curve(rational_quadratic(
                            [refl(sol.p0), refl(sol.p1), refl(sol.p2)],
                            sol.weight,
                        )),
                    ));
                }
                let branches = items.len();
                if mark {
                    items.push(("Point", Geometry::Point(sol.focus1)));
                    items.push(("Point", Geometry::Point(sol.focus2)));
                }
                if let Err(e) = self.curve3_add(items) {
                    return self.curve3_end(Some(format!("Hyperbola: {e}")), false);
                }
                let msg = format!(
                    "Created {branches} hyperbola branch{} (A={}, B={}, exact rational)",
                    if branches != 1 { "es" } else { "" },
                    py_format_g(sol.a),
                    py_format_g(sol.b)
                );
                self.curve3_end(Some(msg), true)
            }
            Kind::Helix | Kind::Spiral => {
                let spiral = r.kind == Kind::Spiral;
                let built = (|| {
                    if r.coil.around {
                        // `_CoilCmd.execute`'s AroundCurve path (MATCH
                        // narwhal3d/commands.py): the spine record, the radial
                        // direction and the turns/pitch all come from the command
                        // state; the coil is pure_core's around-curve planner.
                        let spine = r.coil.spine.as_ref().ok_or("no spine curve selected")?;
                        let (_, tan, _) = spine_eval(spine)
                            .ok_or("spine curve could not be represented as NURBS")?;
                        // `_around_radial_direction`: the picked hint, else the
                        // CPlane X/Y axis, each projected perpendicular to the
                        // spine's start tangent.
                        let t_sq = dot(tan, tan);
                        if t_sq <= 1e-24 {
                            return Err("spine curve has a degenerate start tangent".to_string());
                        }
                        let radial = r
                            .coil
                            .hint
                            .into_iter()
                            .chain([cplane.x, cplane.y])
                            .find_map(|d| {
                                let k = dot(d, tan) / t_sq;
                                let p = [0, 1, 2].map(|j| d[j] - tan[j] * k);
                                (dot(p, p) > 1e-20).then_some(p)
                            })
                            .ok_or("the spine curve has no usable initial radial direction")?;
                        // `_prepare_around_curve`: the turns/pitch value, validated.
                        let (turns_or_pitch, use_pitch) = if r.coil.pitch_mode {
                            let v = match r.proto.option_value("Pitch") {
                                Some(Value::Number(v)) => *v,
                                _ => 0.0,
                            };
                            if !v.is_finite() || v <= 0.0 {
                                return Err("Pitch must be greater than zero".into());
                            }
                            (v, true)
                        } else {
                            let v = match r.proto.option_value("Turns") {
                                Some(Value::Number(v)) => *v,
                                _ => DEFAULT_TURNS,
                            };
                            if !v.is_finite() || v <= 0.0 || v > MAX_AROUND_TURNS {
                                return Err(format!(
                                    "Turns must be greater than zero and at most {}",
                                    py_format_g(MAX_AROUND_TURNS)
                                ));
                            }
                            (v, false)
                        };
                        // `_radius`: Spiral honours the Diameter/Radius mode in force
                        // when each radius was committed (`_around_size_modes`).
                        let (r0, r1) = if spiral {
                            let m0 = r.coil.around_size[0].unwrap_or(r.coil.diameter);
                            let m1 = r.coil.around_size[1].unwrap_or(r.coil.diameter);
                            (
                                r.radius_with(scalar(r.proto.args.get(1)).unwrap_or(0.0), m0)?,
                                r.radius_with(scalar(r.proto.args.get(2)).unwrap_or(0.0), m1)?,
                            )
                        } else {
                            let rad = r.radius(scalar(r.proto.args.get(1)).unwrap_or(0.0))?;
                            (rad, rad)
                        };
                        let (c, dev, spine_len, turns) = around_curve(
                            spine,
                            radial,
                            r0,
                            r1,
                            turns_or_pitch,
                            use_pitch,
                            r.coil.reverse,
                            TOLERANCE,
                        )?;
                        let pitch = spine_len / turns;
                        Ok((c, dev, turns, pitch, r0, r1))
                    } else {
                        let (start, end) = r.axis(&cplane).ok_or("missing axis")?;
                        let axis_length = text::dist(start, end);
                        if axis_length <= 1e-12 {
                            return Err("axis start and end must be different".to_string());
                        }
                        if spiral && r.coil.flat && r.coil.pitch_mode {
                            return Err("Pitch cannot take precedence in Flat mode".into());
                        }
                        let r0 = r.radius(scalar(r.proto.args.get(2)).unwrap_or(0.0))?;
                        let r1 = if spiral {
                            r.radius(scalar(r.proto.args.get(3)).unwrap_or(0.0))?
                        } else {
                            r0
                        };
                        let turns = r.turns(axis_length)?;
                        let radial = radial_direction(&cplane, start, end, r.coil.start_pick)?;
                        let flat = spiral && r.coil.flat;
                        let (c, dev) =
                            coil_curve(start, end, radial, r0, r1, turns, r.coil.reverse, flat)?;
                        let pitch = if flat { 0.0 } else { axis_length / turns };
                        Ok((c, dev, turns, pitch, r0, r1))
                    }
                })();
                let (c, dev, turns, pitch, r0, r1) = match built {
                    Ok(v) => v,
                    Err(e) => return self.curve3_end(Some(format!("{name}: {e}")), false),
                };
                // `_StickySizeMixin._feed`: record the values used. AroundCurve moves
                // the radius steps and clears the sticky defaults, so it records none.
                let raw2 = scalar(r.proto.args.get(2)).unwrap_or(0.0);
                let raw3 = scalar(r.proto.args.get(3)).unwrap_or(0.0);
                let diameter = r.coil.diameter;
                let around = r.coil.around;
                let n = match self.curve3_add(vec![(name, Geometry::Curve(c))]) {
                    Ok(n) => n,
                    Err(e) => return self.curve3_end(Some(format!("{name}: {e}")), false),
                };
                if !around {
                    let size = if diameter { raw2 / 2.0 } else { raw2 }.abs();
                    if spiral {
                        self.crv3_sticky.spiral = [size, raw3.abs()];
                    } else {
                        self.crv3_sticky.helix = size;
                    }
                }
                let msg = if spiral {
                    format!(
                        "Created {} ({} turns, pitch {}, radii {}->{}, NURBS deviation {})",
                        n[0],
                        py_format_g(turns),
                        py_format_g(pitch),
                        py_format_g(r0),
                        py_format_g(r1),
                        py_format_g_prec(dev, 3)
                    )
                } else {
                    format!(
                        "Created {} ({} turns, pitch {}, NURBS deviation {})",
                        n[0],
                        py_format_g(turns),
                        py_format_g(pitch),
                        py_format_g_prec(dev, 3)
                    )
                };
                self.curve3_end(Some(msg), true)
            }
            _ => self.curve3_end(None, false),
        }
    }

    /// Feeds the HandleCurve session and performs its build.
    fn curve3_handle(&mut self, input: hcs::SessionInputV1<'_>) -> Changed {
        let r = self.crv3.as_mut().expect("running");
        let s = r.hc.as_ref().expect("session");
        r.hc_request += 1;
        let req = r.hc_request;
        let ctx = Context::default();
        let (next, reply) = match s.feed(req, 0, input, &ctx) {
            Ok(v) => v,
            Err(_) => return self.curve3_say(Some("HandleCurve: invalid input".into())),
        };
        match reply.action.clone() {
            hcs::ReturnedActionV1::EmitEffect { effect_id, .. } => {
                let (claimed, packet) = match next.claim(req, effect_id, 0) {
                    Ok(v) => v,
                    Err(_) => return self.curve3_end(Some("HandleCurve: failed".into()), false),
                };
                let plan = packet.plan_exact_curve();
                let built = match plan {
                    Ok(p) => {
                        let cvs: Vec<P3> =
                            p.controls.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
                        // Already openNURBS knots (`3 * segments + 3`).
                        let knots = p.knots.clone();
                        self.curve3_add(vec![(
                            "HandleCurve",
                            Geometry::Curve(curve(4, knots, &cvs)),
                        )])
                    }
                    Err(e) => Err(format!("{e:?}")),
                };
                let outcome = match &built {
                    Ok(n) => hcs::EffectOutcomeV1::Applied {
                        revision: 1,
                        label: &n[0],
                    },
                    Err(e) => hcs::EffectOutcomeV1::Failed {
                        revision: 0,
                        reason: e,
                    },
                };
                let msg = claimed
                    .resolve(req, effect_id, outcome)
                    .map(|(_, rep)| rep.message)
                    .unwrap_or_else(|_| "HandleCurve: failed".into());
                self.curve3_end(Some(msg), built.is_ok())
            }
            hcs::ReturnedActionV1::Done { message } | hcs::ReturnedActionV1::Cancel { message } => {
                self.curve3_end(Some(message), false)
            }
            hcs::ReturnedActionV1::Refuse { message, terminal } => {
                if terminal {
                    return self.curve3_end(Some(message), false);
                }
                let r = self.crv3.as_mut().expect("running");
                r.hc = Some(next);
                self.curve3_say(Some(message))
            }
            hcs::ReturnedActionV1::Prompt { message, .. } => {
                let r = self.crv3.as_mut().expect("running");
                r.hc = Some(next);
                self.curve3_say(Some(message))
            }
        }
    }

    /// A typed answer: a point, an option, a value or Enter.
    pub(super) fn curve3_input(&mut self, line: &str) -> Changed {
        let cplane = self.curve3_cplane();
        let ctx = Context {
            cplane,
            ..Default::default()
        };
        let Some(r) = self.crv3.as_mut() else {
            return Changed::default();
        };
        let raw = narwhal_command_core::protocol::strip(line);
        match r.kind {
            Kind::HandleCurve => {
                if raw.is_empty() {
                    return self.curve3_handle(hcs::SessionInputV1::Enter);
                }
                let owned = raw.to_string();
                return self.curve3_handle(hcs::SessionInputV1::Text(&owned));
            }
            Kind::InterpCrv => {
                let (step, event) = r.proto.feed_text_with_option_event(line, &ctx);
                return match event {
                    Some(OptionEvent::Set(name, _)) if name == "Degree" || name == "Knots" => {
                        let (degree, style) = interp_settings(&r.proto);
                        if let Some(e) = degree_refusal(degree, false) {
                            let (d0, s0) = self.crv3_sticky.interp;
                            set_interp_settings(&mut r.proto, d0, s0);
                            return self.curve3_say(Some(e));
                        }
                        self.crv3_sticky.interp = (degree, style);
                        self.curve3_say(step.message)
                    }
                    Some(OptionEvent::Mode(m)) if m == "Undo" => {
                        let msg = if r.proto.args.pop().is_none() {
                            "InterpCrv: there is no point to undo".to_string()
                        } else {
                            format!(
                                "InterpCrv: removed the last point ({} left)",
                                r.proto.args.len()
                            )
                        };
                        self.curve3_say(Some(msg))
                    }
                    Some(OptionEvent::Mode(m)) if m == "StartTangent" => {
                        if r.proto.args.is_empty() {
                            r.start_tangent_next = true;
                        } else {
                            r.asking_tangent = Some(0);
                        }
                        self.curve3_say(None)
                    }
                    Some(OptionEvent::Mode(m)) if m == "EndTangent" => {
                        if r.proto.args.is_empty() {
                            return self.curve3_say(Some(
                                "InterpCrv: EndTangent needs a point first".into(),
                            ));
                        }
                        r.asking_tangent = Some(1);
                        self.curve3_say(None)
                    }
                    _ if r.asking_tangent.is_some() && raw.is_empty() => {
                        r.asking_tangent = None;
                        self.curve3_say(Some("InterpCrv: no direction given; not set".into()))
                    }
                    Some(OptionEvent::Mode(m)) if m == "Close" => {
                        let pts = points(&r.proto);
                        if pts.len() < 3 {
                            return self.curve3_say(Some(
                                "InterpCrv: Close needs at least three points".into(),
                            ));
                        }
                        self.curve3_interp(pts, true)
                    }
                    _ => match step.next {
                        Next::Execute => {
                            let pts = points(&r.proto);
                            self.curve3_interp(pts, false)
                        }
                        Next::Continue if step.message.is_none() && !raw.is_empty() => {
                            self.curve3_after_interp_point()
                        }
                        Next::Continue => self.curve3_say(step.message),
                        _ => self.curve3_end(step.message, false),
                    },
                };
            }
            _ => {}
        }
        let i = r.proto.step_index;
        let pending = r.proto.has_pending_option();
        let is_option = !raw.is_empty() && r.proto.matches_any_option(raw);
        if r.coil() && !pending && !is_option {
            let around = r.coil.around;
            if around && i == 0 {
                // `_CoilCmd._feed_objects_step`: the "Select curve:" step takes a
                // typed object id or the first selected object; a curve is required.
                return self.curve3_select_curve(raw);
            }
            let first = r.first_radius_step();
            // Helix Vertical (MEASURED #068 item 7): a typed length stays on the prompt;
            // the next bare Enter takes it.
            if r.kind == Kind::Helix && r.coil.vertical && i == 1 {
                if let Ok(v) = text::parse_number(raw, ctx.model_unit) {
                    r.coil.locked_axis = Some(v);
                    return self.curve3_say(None);
                }
                if raw.is_empty() {
                    if let Some(v) = r.coil.locked_axis.take() {
                        let step = r.proto.advance_arg(Arg::Number(v));
                        return self.curve3_step(step.next, step.message);
                    }
                }
            }
            if i == 1 && r.coil.vertical && !raw.is_empty() {
                // `_parse_distance`: a number, else a point's height along the normal.
                let start = points(&r.proto)[0];
                let l = match text::parse_number(raw, ctx.model_unit) {
                    Ok(v) => v,
                    Err(_) => match text::parse_point(raw, &cplane, Some(start), ctx.model_unit) {
                        Ok(p) => dot(sub(p, start), cplane.z),
                        Err(e) => return self.curve3_say(Some(e)),
                    },
                };
                let step = r.proto.advance_arg(Arg::Number(l));
                return self.curve3_step(step.next, step.message);
            }
            if r.radius_steps().contains(&i) {
                if around {
                    // `_parse_distance`: the size mode in force is recorded for this
                    // step (`_around_size_modes`).
                    r.coil.around_size[i - 1] = Some(r.coil.diameter);
                }
                // The first radius: a typed number stays locked (MEASURED #068 item 2).
                if i == first {
                    if let Ok(v) = text::parse_number(raw, ctx.model_unit) {
                        r.coil.locked = Some(v);
                        return self.curve3_say(None);
                    }
                    if let Some(v) = r.coil.locked {
                        if raw.is_empty() || raw.contains(',') || raw.contains('<') {
                            r.coil.locked = None;
                            if around && !raw.is_empty() {
                                // A point pick orients the initial radial direction
                                // (`_record_around_radial_pick`); the locked radius
                                // still commits.
                                let hint = r.coil.spine.as_ref().and_then(|spine| {
                                    let (start, _, _) = spine_eval(spine)?;
                                    text::parse_point(raw, &cplane, Some(start), ctx.model_unit)
                                        .ok()
                                        .and_then(|p| around_pick(spine, p).0)
                                });
                                if let Some(h) = hint {
                                    r.coil.hint = Some(h);
                                }
                            } else if !raw.is_empty() {
                                // A typed start point orients the coil; the locked
                                // radius still commits.
                                if let Some((start, _)) = r.axis(&cplane) {
                                    r.coil.start_pick = text::parse_point(
                                        raw,
                                        &cplane,
                                        Some(start),
                                        ctx.model_unit,
                                    )
                                    .ok();
                                }
                            }
                            let step = r.proto.advance_arg(Arg::Number(v));
                            return self.curve3_step(step.next, step.message);
                        }
                    }
                }
                if raw.is_empty() {
                    // `_enter_default`: the sticky value, else the base cancels.
                    let spiral_zero =
                        r.kind == Kind::Spiral && i == 3 && self.crv3_sticky.spiral[1] <= 0.0;
                    let r = self.crv3.as_mut().expect("running");
                    return match r.sticky_key(&self.crv3_sticky).filter(|_| !spiral_zero) {
                        Some(v) => {
                            let step = r.proto.advance_arg(Arg::Number(v));
                            self.curve3_step(step.next, step.message)
                        }
                        None => {
                            let name = r.name();
                            self.curve3_end(Some(format!("{name} cancelled")), false)
                        }
                    };
                }
                if around {
                    // AroundCurve: a typed number measures directly; a point pick
                    // orients the initial radial direction and measures from the
                    // spine (`_parse_distance` / `_record_around_radial_pick`).
                    let Some(spine) = r.coil.spine.clone() else {
                        return quiet();
                    };
                    let eval = spine_eval(&spine);
                    let v = match text::parse_number(raw, ctx.model_unit) {
                        Ok(v) => v,
                        Err(_) => {
                            let Some(eval) = eval else {
                                return quiet();
                            };
                            let base = if r.kind == Kind::Spiral && i == 2 {
                                eval.2
                            } else {
                                eval.0
                            };
                            match text::parse_point(raw, &cplane, Some(base), ctx.model_unit) {
                                Ok(p) => {
                                    if i == first {
                                        let (hint, proj) = around_pick(&spine, p);
                                        if hint.is_some() {
                                            r.coil.hint = hint;
                                        }
                                        proj.unwrap_or_else(|| text::dist(base, p))
                                    } else {
                                        text::dist(base, p)
                                    }
                                }
                                Err(e) => return self.curve3_say(Some(e)),
                            }
                        }
                    };
                    let step = r.proto.advance_arg(Arg::Number(v));
                    return self.curve3_step(step.next, step.message);
                }
                let Some((start, end)) = r.axis(&cplane) else {
                    return quiet();
                };
                let base = if r.kind == Kind::Spiral && i == 3 {
                    end
                } else {
                    start
                };
                let v = match text::parse_number(raw, ctx.model_unit) {
                    Ok(v) => v,
                    Err(_) => match text::parse_point(raw, &cplane, Some(base), ctx.model_unit) {
                        Ok(p) => {
                            if i == first {
                                r.coil.start_pick = Some(p);
                            }
                            text::dist(base, p)
                        }
                        Err(e) => return self.curve3_say(Some(e)),
                    },
                };
                let step = r.proto.advance_arg(Arg::Number(v));
                return self.curve3_step(step.next, step.message);
            }
        }
        let (step, event) = r.proto.feed_text_with_option_event(line, &ctx);
        match event {
            Some(e) => self.curve3_option(e, step.message),
            None => self.curve3_step(step.next, step.message),
        }
    }

    /// `on_mode` / `on_option_set` for Helix, Spiral and Parabola.
    fn curve3_option(&mut self, event: OptionEvent, said: Option<String>) -> Changed {
        let r = self.crv3.as_mut().expect("running");
        let name = r.name();
        let yn = |b: bool| if b { "Yes" } else { "No" };
        let msg = match (r.kind, event) {
            // `Parabola3PtCmd.on_option_set`.
            (Kind::Parabola3Pt, OptionEvent::Set(o, Value::Text(v)))
                if o == "Mode" || o == "PickOrder" =>
            {
                if !r.proto.args.is_empty() {
                    format!("Parabola3Pt: {o} must be set before picking points")
                } else if o == "PickOrder" && text_option(&r.proto, "Mode", "") == "Focus" {
                    // OURS (#39): Focus has no order to choose.
                    r.proto
                        .set_option_value("PickOrder", Value::Text("Default".into()));
                    "Parabola3Pt: PickOrder is not available with Mode=Focus".into()
                } else {
                    let mut note = "";
                    if o == "Mode"
                        && v == "Focus"
                        && text_option(&r.proto, "PickOrder", "Default") != "Default"
                    {
                        r.proto
                            .set_option_value("PickOrder", Value::Text("Default".into()));
                        note = " (PickOrder reset to Default; it does not apply to Focus)";
                    }
                    let steps = parabola3pt_steps(
                        text_option(&r.proto, "Mode", "ThroughPoint"),
                        text_option(&r.proto, "PickOrder", "Default"),
                    );
                    r.proto.set_steps(steps);
                    format!("Parabola3Pt: {o}={v}{note}")
                }
            }
            // `HyperbolaCmd.on_mode`.
            (Kind::Hyperbola, OptionEvent::Mode(m))
                if HYPERBOLA_MODES.iter().any(|(n, _, _)| *n == m) =>
            {
                if !r.proto.args.is_empty() {
                    format!("Hyperbola: {m} is chosen before the first point")
                } else {
                    let (n, code, steps) = *HYPERBOLA_MODES
                        .iter()
                        .find(|(n, _, _)| *n == m)
                        .expect("listed");
                    r.hyperbola = code;
                    r.proto.set_steps(
                        steps
                            .iter()
                            .map(|s| ((*s).into(), StepKind::Point))
                            .collect(),
                    );
                    let label = if n == "Default" { "Center" } else { n };
                    format!("Hyperbola: {label} construction")
                }
            }
            (Kind::Parabola, OptionEvent::Mode(m)) if m == "Focus" || m == "Vertex" => {
                if !r.proto.args.is_empty() {
                    format!("Parabola: {m} must be chosen before picking points")
                } else {
                    r.vertex = m == "Vertex";
                    let steps = if r.vertex { VERTEX_STEPS } else { FOCUS_STEPS };
                    r.proto
                        .set_steps(steps.iter().map(|(s, k)| ((*s).into(), *k)).collect());
                    format!("Parabola: {m} construction")
                }
            }
            (Kind::Spiral, OptionEvent::Mode(m)) if m == "Flat" => {
                if r.coil.around {
                    "Spiral: Flat cannot be combined with AroundCurve".into()
                } else {
                    r.coil.flat = true;
                    "Spiral: Flat=Yes -- the curve remains in the axis-start plane".into()
                }
            }
            (_, OptionEvent::Mode(m)) if m == "AroundCurve" => {
                // `_CoilCmd._enter_around_curve` (MATCH narwhal3d/commands.py): the
                // axis prompts are replaced by a curve-selection step plus the
                // command's radius step(s). OURS in the reference: its help does not
                // document the AroundCurve prompt sequence beyond the curve pick.
                if r.proto.step_index > 0 || !r.proto.args.is_empty() {
                    format!("{name}: AroundCurve must be chosen before the axis start")
                } else if r.coil.vertical {
                    format!("{name}: AroundCurve cannot be combined with Vertical")
                } else if r.coil.flat {
                    format!("{name}: AroundCurve cannot be combined with Flat")
                } else {
                    r.coil.around = true;
                    r.coil.spine = None;
                    r.coil.hint = None;
                    r.coil.around_size = [None, None];
                    let own: &[(&str, StepKind)] = match r.kind {
                        Kind::Helix => &HELIX_STEPS,
                        _ => &SPIRAL_STEPS,
                    };
                    let mut steps = vec![("Select curve:".to_string(), StepKind::Objects)];
                    for &(label, kind) in &own[2..] {
                        let label = if r.coil.diameter {
                            label
                                .replace("radius", "diameter")
                                .replace("Radius", "Diameter")
                        } else {
                            label.to_string()
                        };
                        steps.push((label, kind));
                    }
                    r.proto.set_steps(steps);
                    format!("{name}: AroundCurve -- select a spine curve")
                }
            }
            (_, OptionEvent::Set(o, Value::Text(v))) if o == "Mode" => {
                r.coil.pitch_mode = v.to_ascii_lowercase().starts_with('p');
                format!(
                    "{name}: {} takes precedence; ReverseTwist={}",
                    if r.coil.pitch_mode { "Pitch" } else { "Turns" },
                    yn(r.coil.reverse)
                )
            }
            (_, OptionEvent::Set(o, Value::Bool(b))) if o == "ReverseTwist" => {
                r.coil.reverse = b;
                format!("{name}: ReverseTwist={}", yn(r.coil.reverse))
            }
            (_, OptionEvent::Mode(m)) if m == "Vertical" => {
                if r.coil.around {
                    format!("{name}: Vertical cannot be combined with AroundCurve")
                } else if r.proto.step_index > 1 {
                    format!("{name}: Vertical must be chosen before the axis end")
                } else {
                    r.coil.vertical = true;
                    // MEASURED #068 item 7: Helix asks "End of axis:"; Spiral "Axis length:".
                    let label = if r.kind == Kind::Helix {
                        "End of axis:"
                    } else {
                        "Axis length:"
                    };
                    let mut steps = r.proto.steps().to_vec();
                    steps[1] = (label.into(), StepKind::Distance);
                    r.proto.set_steps(steps);
                    format!("{name}: axis is vertical to the construction plane")
                }
            }
            (_, OptionEvent::Set(o, Value::Text(v))) if o == "Diameter/Radius" => {
                r.coil.diameter = v.to_ascii_lowercase().starts_with('d');
                let own: Vec<&str> = match r.kind {
                    Kind::Helix => HELIX_STEPS.iter().map(|s| s.0).collect(),
                    _ => SPIRAL_STEPS.iter().map(|s| s.0).collect(),
                };
                let mut steps = r.proto.steps().to_vec();
                for &i in r.radius_steps() {
                    // AroundCurve's "Select curve:" step shifts the radius steps by
                    // one, so the relabel base is the original step at i + 1.
                    let original = own[if r.coil.around { i + 1 } else { i }];
                    steps[i].0 = if r.coil.diameter {
                        original
                            .replace("radius", "diameter")
                            .replace("Radius", "Diameter")
                    } else {
                        original.to_string()
                    };
                }
                r.proto.set_steps(steps);
                format!(
                    "{name}: size input is {}",
                    if r.coil.diameter {
                        "diameter"
                    } else {
                        "radius"
                    }
                )
            }
            (_, OptionEvent::Set(o, Value::Number(v))) if o == "Turns" || o == "Pitch" => {
                let turns = o == "Turns";
                if !v.is_finite() || v <= 0.0 {
                    let prev = if turns {
                        r.coil.last_turns
                    } else {
                        r.coil.last_pitch
                    };
                    r.proto.set_option_value(&o, Value::Number(prev));
                    if turns {
                        // MEASURED: the Turns value prompt stays open.
                        let _ = r.proto.feed_text("Turns", &Context::default());
                        "Number must be bigger than or equal to 1.49012e-08".into()
                    } else {
                        format!("{name}: Pitch must be greater than zero")
                    }
                } else {
                    if turns {
                        r.coil.last_turns = v;
                    } else {
                        r.coil.last_pitch = v;
                    }
                    r.coil.pitch_mode = !turns;
                    r.proto.set_option_value(
                        "Mode",
                        Value::Text(if turns { "Turns" } else { "Pitch" }.into()),
                    );
                    format!("{name}: {o}={} takes precedence", py_format_g(v))
                }
            }
            _ => return self.curve3_say(said),
        };
        self.curve3_say(Some(msg))
    }

    /// MEASURED `_CoilCmd.axis_constraint`: Helix/Spiral Vertical's axis end rides the
    /// CPlane normal through the start.
    pub(super) fn crv3_axis(&self) -> Option<(P3, P3)> {
        let r = self.crv3.as_ref()?;
        if !r.coil.vertical || r.proto.step_index != 1 {
            return None;
        }
        match r.proto.args.first()? {
            Arg::Point(p) => Some((*p, self.runner.cplane.z)),
            _ => None,
        }
    }

    /// The running curve tool's picked points (in-progress snap targets).
    pub(super) fn crv3_picked(&self) -> Vec<P3> {
        self.crv3
            .as_ref()
            .map(|r| {
                r.proto
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        Arg::Point(p) => Some(*p),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `preview.py`'s live preview for the running command at `cursor` (display only).
    pub(super) fn curve3_preview(&self, cursor: P3) -> Option<Vec<Vec<P3>>> {
        let r = self.crv3.as_ref()?;
        let pts = points(&r.proto);
        match r.kind {
            // MEASURED preview_interpcrv: a rubber line, then the commit's interpolation
            // through every point and the cursor (24 samples per span).
            Kind::InterpCrv => {
                let first = *pts.first()?;
                if pts.len() == 1 {
                    return Some(vec![vec![first, cursor]]);
                }
                let mut through = pts.clone();
                through.push(cursor);
                if through.windows(2).any(|w| text::dist(w[0], w[1]) <= 1e-9) {
                    through = pts.clone();
                }
                let n = through.len() - 1;
                let picks = &through[..n];
                let last = through[n];
                let (degree, style) = interp_settings(&r.proto);
                match narwhal_pure_core::preview_compute_interpcrv::interpcrv_preview_packet(
                    picks,
                    last,
                    degree as i32,
                    style,
                    INTERP_SAMPLES,
                ) {
                    Ok(p) => Some(p.rows()),
                    Err(_) => Some(vec![pts.into_iter().chain([cursor]).collect()]),
                }
            }
            // MEASURED preview_parabola: the rubber line, then pure_core op 9.
            Kind::Parabola => {
                let first = *pts.first()?;
                if pts.len() < 2 {
                    return Some(vec![vec![first, cursor]]);
                }
                let half = r.proto.option_value("Half") == Some(&Value::Bool(true));
                let flags = u32::from(r.vertex) | (u32::from(half) << 1);
                let d: Vec<f64> = [pts[0], pts[1], cursor].iter().flatten().copied().collect();
                narwhal_pure_core::preview_primitives::sample(9, &d, CURVE_SAMPLES, flags).ok()
            }
            // Reference help (Hyperbola ShowAsymptotes): at the end step the asymptotes
            // are drawn as a construction guide; they are never added to the document.
            Kind::Hyperbola if pts.len() == 2 && on_opt(&r.proto, "ShowAsymptotes") => {
                let mut rows = vec![vec![pts[1], cursor]];
                let num = |n: &str| match r.proto.option_value(n) {
                    Some(Value::Number(v)) => *v,
                    _ => 1.0,
                };
                if let Ok(sol) = narwhal_pure_core::conic_modes::solve_hyperbola_mode(
                    r.hyperbola,
                    pts[0],
                    pts[1],
                    cursor,
                    num("A"),
                    num("B"),
                ) {
                    rows.extend(hyperbola_asymptotes(&sol).map(|l| l.to_vec()));
                }
                Some(rows)
            }
            // OURS: a rubber line from the last pick (no measured preview for these yet).
            Kind::Parabola3Pt | Kind::Hyperbola => Some(vec![vec![*pts.last()?, cursor]]),
            // MEASURED preview_handlecurve: the pick guide to the cursor and the live curve.
            Kind::HandleCurve => {
                let s = r.hc.as_ref()?.snapshot();
                let mut guide: Vec<P3> =
                    s.pairs.iter().flat_map(|p| [p.anchor, p.handle]).collect();
                guide.extend(s.pending_anchor);
                if guide.is_empty() {
                    return None;
                }
                guide.push(cursor);
                let mut out = vec![guide];
                if let Ok(Some(net)) = r.hc.as_ref()?.preview_control_net(Some(cursor)) {
                    let mut line = Vec::new();
                    for span in net.controls.windows(4).step_by(3) {
                        for k in 0..=24 {
                            if k == 0 && !line.is_empty() {
                                continue;
                            }
                            line.push(cubic_bezier(span, k as f64 / 24.0));
                        }
                    }
                    if !line.is_empty() {
                        out.push(line);
                    }
                }
                Some(out)
            }
            // MEASURED preview_coil: pure_core's coil preview packet.
            Kind::Helix | Kind::Spiral => {
                use narwhal_pure_core::preview_compute_coil as pc;
                let start = match r.proto.args.first()? {
                    Arg::Point(p) => *p,
                    _ => return None,
                };
                let c = self.curve3_cplane();
                let (mut axis_kind, mut axis_end, mut vertical_length) = (0, [0.0; 3], 0.0);
                match r.proto.args.get(1) {
                    Some(Arg::Number(v)) if r.coil.vertical => {
                        axis_kind = 1;
                        vertical_length = *v;
                    }
                    Some(Arg::Point(p)) => {
                        axis_kind = 2;
                        axis_end = *p;
                    }
                    _ => {}
                }
                let spiral = r.kind == Kind::Spiral;
                let mut flags = u32::from(spiral)
                    | (u32::from(r.coil.reverse) << 1)
                    | (u32::from(r.coil.flat) << 2);
                let mut locked_radius = 0.0;
                if let (Some(v), 2) = (r.coil.locked, r.proto.args.len()) {
                    flags |= 8;
                    locked_radius = v;
                }
                let (mut a2, mut a3) = (0.0, 0.0);
                if spiral {
                    if let Some(v) = scalar(r.proto.args.get(2)) {
                        flags |= 16;
                        a2 = v;
                        if let Some(v) = scalar(r.proto.args.get(3)) {
                            flags |= 32;
                            a3 = v;
                        }
                    }
                }
                let num = |n: &str, d: f64| match r.proto.option_value(n) {
                    Some(Value::Number(v)) => *v,
                    _ => d,
                };
                let req = pc::CoilPreviewRequest {
                    start,
                    axis_end,
                    cursor,
                    plane_xaxis: c.x,
                    plane_yaxis: c.y,
                    plane_zaxis: c.z,
                    vertical_length,
                    locked_radius,
                    arg2_scalar: a2,
                    arg3_scalar: a3,
                    turns_opt: num("Turns", DEFAULT_TURNS),
                    pitch_opt: num("Pitch", 1.0),
                    axis_kind,
                    coil_mode: u32::from(r.coil.pitch_mode),
                    size_mode: u32::from(r.coil.diameter),
                    flags,
                };
                pc::compute_coil_preview(&req).ok()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{four_views, last, typed};
    use super::*;
    use crate::snap;
    use narwhal_pure_core::nearest::Nurbs;

    fn said(a: &App, line: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l == line)
    }

    fn curve_at(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    fn on_curve(c: &NurbsCurve, p: P3) -> f64 {
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (t0, t1) = n.domain();
        (0..=4000)
            .map(|i| text::dist(n.point(t0 + (t1 - t0) * i as f64 / 4000.0), p))
            .fold(f64::INFINITY, f64::min)
    }

    fn top_cursor(a: &mut App, p: P3) {
        a.scene.active = 0;
        let (x, y) = snap::project(&a.scene.views[0].camera, p).unwrap();
        a.cursor(x, y);
    }

    fn ghost_has(a: &App, p: P3) -> bool {
        let (x, y) = snap::project(&a.scene.views[0].camera, p).unwrap();
        a.hud.marks.preview.iter().any(|s| {
            s.iter()
                .any(|q| (q.0 - x).abs() < 1.5 && (q.1 - y).abs() < 1.5)
        })
    }

    #[test]
    fn every_command_is_host_run() {
        for n in names() {
            assert!(crate::app::HOST_RUN_COMMANDS.contains(&n), "{n}");
        }
    }

    #[test]
    fn interpcrv_passes_through_its_points_open_and_closed() {
        let mut a = four_views();
        typed(&mut a, "InterpCrv\n");
        assert_eq!(
            last(&a),
            "Start of curve ( Degree=3  Knots=Chord  StartTangent ):"
        );
        typed(&mut a, "0,0,0\n4,3,0\n");
        assert_eq!(
            last(&a),
            "Next point. Press Enter when done ( Degree=3  Knots=Chord  EndTangent  Undo ):"
        );
        typed(&mut a, "8,-1,0\n");
        assert_eq!(
            last(&a),
            "Next point. Press Enter when done ( Degree=3  Knots=Chord  Close  EndTangent  Undo ):"
        );
        typed(&mut a, "Undo\n");
        assert!(said(&a, "InterpCrv: removed the last point (2 left)"));
        typed(&mut a, "8,-1,0\n12,2,0\n\n");
        assert_eq!(last(&a), "Created InterpCrv1");
        let c = curve_at(&a, 0);
        assert_eq!((c.order, c.cvs.len() / 4), (4, 4));
        for p in [
            [0.0, 0.0, 0.0],
            [4.0, 3.0, 0.0],
            [8.0, -1.0, 0.0],
            [12.0, 2.0, 0.0],
        ] {
            assert!(on_curve(&c, p) < 1e-2, "{p:?}");
        }
        // Autoclose on the start point: the periodic cubic through the unique points.
        typed(&mut a, "InterpCrv\n0,0,0\n4,0,0\n4,4,0\n0,0,0\n");
        assert_eq!(last(&a), "Created InterpCrv2");
        let c = curve_at(&a, 1);
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, false).unwrap();
        let (t0, t1) = n.domain();
        assert!(text::dist(n.point(t0), n.point(t1)) < 1e-9, "closed");
        assert!(text::dist(n.point(t0), [0.0, 0.0, 0.0]) < 1e-9);
        assert!(on_curve(&c, [4.0, 4.0, 0.0]) < 1e-2);
        // A duplicate pick is refused by name.
        typed(&mut a, "InterpCrv\n1,1,0\n1,1,0\n\n");
        assert!(
            last(&a).starts_with("points 0 and 1 are coincident"),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
    }

    /// #1703: StartTangent at the start prompt, then the start point and a direction
    /// point: the derivative at t=0 is parallel to +Y and the curve still passes through
    /// every point; EndTangent ends the curve along its direction. One Undo each.
    #[test]
    fn interpcrv_start_and_end_tangent_set_the_end_directions() {
        let mut a = four_views();
        typed(&mut a, "InterpCrv\nStartTangent\n0,0,0\n");
        assert_eq!(last(&a), "Start direction:");
        typed(&mut a, "0,5,0\n");
        assert_eq!(
            last(&a),
            "Next point ( Degree=3  Knots=Chord  EndTangent  Undo ):"
        );
        typed(&mut a, "5,0,0\n10,0,0\n\n");
        assert_eq!(last(&a), "Created InterpCrv1");
        let c = curve_at(&a, 0);
        // A clamped curve's derivative at t=0 lies along its first control leg.
        let d = [
            c.cvs[4] - c.cvs[0],
            c.cvs[5] - c.cvs[1],
            c.cvs[6] - c.cvs[2],
        ];
        assert!(
            d[1] > 0.0 && d[0].abs() < 1e-9 && d[2].abs() < 1e-9,
            "{d:?}"
        );
        for p in [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [10.0, 0.0, 0.0]] {
            assert!(on_curve(&c, p) < 1e-2, "{p:?}");
        }
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
        // EndTangent: the last control leg points down -Y; the curve is made at once.
        typed(&mut a, "InterpCrv\n0,0,0\n4,3,0\n8,-1,0\nEndTangent\n");
        assert_eq!(last(&a), "End direction:");
        typed(&mut a, "8,-5,0\n");
        assert!(last(&a).starts_with("Created InterpCrv"), "{}", last(&a));
        let c = curve_at(&a, 0);
        let k = c.cvs.len() / 4;
        let (u, w) = (&c.cvs[4 * (k - 2)..4 * (k - 1)], &c.cvs[4 * (k - 1)..]);
        assert!((w[0] / w[3] - u[0] / u[3]).abs() < 1e-9 && w[1] / w[3] < u[1] / u[3]);
        assert!(on_curve(&c, [4.0, 3.0, 0.0]) < 1e-2);
        // Degree 1 with a tangent is refused by name; nothing is added.
        typed(
            &mut a,
            "InterpCrv\nDegree\n1\nStartTangent\n0,0,0\n0,1,0\n2,0,0\n\n",
        );
        assert_eq!(
            last(&a),
            "InterpCrv: StartTangent and EndTangent need Degree 3 or more (got 1)"
        );
        assert_eq!(a.scene.doc.objects.len(), 1);
    }

    #[test]
    fn interpcrv_degree_and_knots_are_remembered_and_built_exactly() {
        let mut a = four_views();
        typed(&mut a, "InterpCrv\nDegree\n1\nKnots\nUniform\n");
        assert_eq!(
            last(&a),
            "Start of curve ( Degree=1  Knots=Uniform  StartTangent ):"
        );
        typed(&mut a, "0,0,0\n4,3,0\n8,-1,0\n\n");
        let c = curve_at(&a, 0);
        // Degree 1 through three points: the polyline itself, uniform knots.
        assert_eq!((c.order, c.cvs.len() / 4), (2, 3));
        assert_eq!(c.knots, vec![0.0, 0.5, 1.0]);
        // Remembered on the next run; the preview follows the degree (straight segments).
        typed(&mut a, "InterpCrv\n");
        assert_eq!(
            last(&a),
            "Start of curve ( Degree=1  Knots=Uniform  StartTangent ):"
        );
        typed(&mut a, "0,0,0\n4,3,0\n");
        let rows = a.curve3_preview([8.0, -1.0, 0.0]).unwrap();
        let pts: Vec<P3> = rows.into_iter().flatten().collect();
        assert!(pts.iter().all(|p| {
            let on_a = (p[0] <= 4.0 + 1e-9) && (p[1] - 0.75 * p[0]).abs() < 1e-9;
            let on_b = (p[0] >= 4.0 - 1e-9) && (p[1] - (3.0 - (p[0] - 4.0))).abs() < 1e-9;
            on_a || on_b
        }));
        // An even degree is refused by name and the remembered one kept.
        typed(&mut a, "Degree\n2\n");
        assert!(said(
            &a,
            "InterpCrv: Degree 2 is not implemented yet; the exact \
             interpolation builds odd degrees only"
        ));
        assert_eq!(
            last(&a),
            "Next point. Press Enter when done ( Degree=1  Knots=Uniform  EndTangent  Undo ):"
        );
        typed(&mut a, "\u{1b}");
        // Degree 3 with SqrtChrd knots: the cubic through its points. Spans 1, 4, 9, 16 give
        // sqrt-chord parameters 0, .1, .3, .6, 1 and the one interior knot their mean 1/3
        // (Chord would give 2/9, Uniform 1/2).
        typed(&mut a, "InterpCrv\nDegree\n3\nKnots\nSqrtChrd\n");
        typed(&mut a, "0,0,0\n1,0,0\n1,4,0\n10,4,0\n10,20,0\n\n");
        let c = curve_at(&a, 1);
        assert_eq!((c.order, c.cvs.len() / 4), (4, 5));
        for p in [[0.0, 0.0, 0.0], [1.0, 4.0, 0.0], [10.0, 20.0, 0.0]] {
            assert!(on_curve(&c, p) < 1e-2, "{p:?}");
        }
        assert!((c.knots[3] - 1.0 / 3.0).abs() < 1e-12, "{:?}", c.knots);
        assert_eq!(a.crv3_sticky.interp, (3, 2));
    }

    #[test]
    fn parabola_focus_and_vertex_like_python() {
        let mut a = four_views();
        typed(&mut a, "Parabola\n");
        assert_eq!(
            last(&a),
            "Parabola focus ( MarkFocus=No  Half=No  Focus  Vertex ):"
        );
        // Focus (0,1), opening +Y, end (2,1): y = x^2/4, a = 1.
        typed(&mut a, "MarkFocus=Yes\n0,1,0\n0,5,0\n2,1,0\n");
        assert!(
            last(&a).starts_with("Focus to vertex distance = 1, length = "),
            "{}",
            last(&a)
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        let c = curve_at(&a, 0);
        assert_eq!((c.order, c.rational), (3, false));
        assert!(on_curve(&c, [0.0, 0.0, 0.0]) < 1e-9);
        assert!(on_curve(&c, [-2.0, 1.0, 0.0]) < 1e-9);
        assert!(
            matches!(a.scene.doc.objects[1].geometry, Geometry::Point(p) if p == [0.0, 1.0, 0.0])
        );
        // Vertex construction, half.
        typed(&mut a, "Parabola\nVertex\n");
        assert!(said(&a, "Parabola: Vertex construction"));
        typed(&mut a, "Half=Yes\n0,0,0\n0,1,0\n4,4,0\n");
        let c = curve_at(&a, 2);
        assert!(on_curve(&c, [4.0, 4.0, 0.0]) < 1e-9);
        assert!(on_curve(&c, [-4.0, 4.0, 0.0]) > 1.0, "half only");
    }

    #[test]
    fn helix_mode_shows_the_setting_in_effect() {
        // B28/8: Mode=Turns / Mode=Pitch follows the value typed last; ReverseTwist=No/Yes.
        let mut a = four_views();
        typed(&mut a, "Helix\nPitch=2\n");
        assert!(last(&a).contains("Mode=Pitch"), "{}", last(&a));
        typed(&mut a, "ReverseTwist\n");
        assert!(last(&a).contains("ReverseTwist=Yes"), "{}", last(&a));
        typed(&mut a, "Mode=Turns\n");
        assert!(last(&a).contains("Mode=Turns"), "{}", last(&a));
    }

    #[test]
    fn helix_and_spiral_like_python() {
        let mut a = four_views();
        typed(&mut a, "Helix\n");
        assert_eq!(
            last(&a),
            "Start of axis ( Vertical  AroundCurve  Diameter/Radius=Radius  Mode=Turns  \
             Turns=10  Pitch=1  ReverseTwist=No ):"
        );
        typed(&mut a, "Turns=4\n0,0,0\n0,0,8\n");
        assert!(
            last(&a).starts_with("Radius and start point <1.000> ("),
            "{}",
            last(&a)
        );
        // A typed radius stays locked until Enter.
        typed(&mut a, "2\n");
        assert!(a.scene.doc.objects.is_empty());
        typed(&mut a, "\n");
        assert!(
            last(&a).starts_with("Created Helix1 (4 turns, pitch 2, NURBS deviation "),
            "{}",
            last(&a)
        );
        let c = curve_at(&a, 0);
        assert_eq!(c.order, 4);
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, false).unwrap();
        let (t0, t1) = n.domain();
        assert!(text::dist(n.point(t0), [2.0, 0.0, 0.0]) < 1e-9);
        assert!(text::dist(n.point(t1), [2.0, 0.0, 8.0]) < 1e-6);
        // Sticky: the next Helix offers the radius used.
        typed(&mut a, "Helix\n0,0,0\n0,0,1\n");
        assert!(
            last(&a).starts_with("Radius and start point <2.000>"),
            "{}",
            last(&a)
        );
        typed(&mut a, "\u{1b}");
        // Spiral: first and second radius; Flat.
        typed(&mut a, "Spiral\nFlat\nTurns=2\n0,0,0\n0,0,5\n3\n\n1\n");
        assert!(
            last(&a).starts_with("Created Spiral1 (2 turns, pitch 0, radii 3->1, NURBS deviation "),
            "{}",
            last(&a)
        );
        let c = curve_at(&a, 1);
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, false).unwrap();
        let (t0, t1) = n.domain();
        assert!(text::dist(n.point(t0), [3.0, 0.0, 0.0]) < 1e-9);
        assert!(text::dist(n.point(t1), [1.0, 0.0, 0.0]) < 1e-6);
        // Reference help: "Pick the first radius and start point" -- the coil starts at
        // the pick, not on CPlane X.
        typed(&mut a, "Helix\nTurns=3\n0,0,0\n0,0,10\n0,5,0\n");
        let c = curve_at(&a, 2);
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, false).unwrap();
        assert!(text::dist(n.point(n.domain().0), [0.0, 5.0, 0.0]) < 1e-9);
        // A locked typed radius keeps its size and takes the pick's direction.
        typed(&mut a, "Spiral\nTurns=3\n0,0,0\n0,0,10\n2\n0,5,0\n1\n");
        let c = curve_at(&a, 3);
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, false).unwrap();
        assert!(text::dist(n.point(n.domain().0), [0.0, 2.0, 0.0]) < 1e-9);
        typed(&mut a, "Helix\nAroundCurve\n");
        // MATCH `_CoilCmd._enter_around_curve`: the option enters AroundCurve mode.
        assert!(said(&a, "Helix: AroundCurve -- select a spine curve"));
    }

    /// A straight rail along +Z: the Line command's exact order-2 NURBS -- the same
    /// record shape pure_core's own straight-line around-curve test uses. Returns the
    /// rail's object id (the native host's object reference).
    fn rail(a: &mut App) -> String {
        typed(a, "Line\n0,0,0\n0,0,10\n");
        assert_eq!(last(a), "Created Line1");
        a.scene.doc.objects[0].id_string()
    }

    #[test]
    fn helix_around_curve_straight_rail() {
        let mut a = four_views();
        let rail_name = rail(&mut a);
        typed(&mut a, "Helix\nAroundCurve\n");
        // MATCH `_CoilCmd._enter_around_curve`: the axis prompts are replaced by the
        // curve-selection step; the command's options stay offered.
        assert!(said(&a, "Helix: AroundCurve -- select a spine curve"));
        assert!(last(&a).starts_with("Select curve ("), "{}", last(&a));
        typed(&mut a, &format!("Turns=3\n{rail_name}\n"));
        // The rail advances the step to the radius prompt (Turns=3 is in force).
        assert!(
            last(&a).starts_with("Radius and start point ("),
            "{}",
            last(&a)
        );
        assert!(last(&a).contains("Turns=3"), "{}", last(&a));
        // A typed radius stays locked until Enter (MEASURED #068 item 2).
        typed(&mut a, "2\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "\n");
        assert!(
            last(&a).starts_with("Created Helix1 (3 turns, pitch 3.33333, NURBS deviation "),
            "{}",
            last(&a)
        );
        let c = curve_at(&a, 1);
        assert_eq!((c.order, c.rational), (4, false));
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (t0, t1) = n.domain();
        // The radial is the CPlane X axis (perpendicular to the +Z rail tangent):
        // the helix starts at rail-start + radius and climbs the rail.
        assert!(text::dist(n.point(t0), [2.0, 0.0, 0.0]) < 1e-9);
        assert!(text::dist(n.point(t1), [2.0, 0.0, 10.0]) < 1e-6);
        // Radius preservation: every sampled point stays `radius` from the rail
        // (the planner qualifies the deviation against the exact locus, <= 0.01).
        for i in 0..=400 {
            let p = n.point(t0 + (t1 - t0) * i as f64 / 400.0);
            let rho = (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!((rho - 2.0).abs() < 0.02, "sample {i}: rho={rho}");
        }
    }

    #[test]
    fn spiral_around_curve_two_radii_and_reverse() {
        let mut a = four_views();
        let rail_name = rail(&mut a);
        // Two radii: the first locks until Enter, the second commits (MEASURED).
        typed(
            &mut a,
            &format!("Spiral\nAroundCurve\nTurns=2\n{rail_name}\n3\n\n1\n"),
        );
        assert!(said(&a, "Spiral: AroundCurve -- select a spine curve"));
        assert!(
            last(&a).starts_with("Created Spiral1 (2 turns, pitch 5, radii 3->1, NURBS deviation "),
            "{}",
            last(&a)
        );
        let forward = curve_at(&a, 1);
        let n = Nurbs::new(
            forward.order,
            &forward.knots,
            &forward.cvs,
            forward.rational,
        )
        .unwrap();
        let (t0, t1) = n.domain();
        assert!(text::dist(n.point(t0), [3.0, 0.0, 0.0]) < 1e-9);
        assert!(text::dist(n.point(t1), [1.0, 0.0, 10.0]) < 1e-6);
        // The radius tapers 3 -> 1 along the rail (mid-curve: 2).
        let mid = n.point((t0 + t1) / 2.0);
        let rho = (mid[0] * mid[0] + mid[1] * mid[1]).sqrt();
        assert!((rho - 2.0).abs() < 0.02);
        // ReverseTwist flips the sense of the winding around the rail.
        typed(
            &mut a,
            &format!("Spiral\nAroundCurve\nTurns=2\nReverseTwist\n{rail_name}\n3\n\n1\n"),
        );
        assert!(said(&a, "Spiral: ReverseTwist=Yes"));
        assert!(last(&a).starts_with("Created Spiral2 ("), "{}", last(&a));
        let rev = curve_at(&a, 2);
        // A sample near z = 1.25 (a quarter-turn in): forward winds +Y of the rail,
        // reverse -Y (the RMF frame along a straight line is constant).
        let y_near = |c: &NurbsCurve| {
            let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
            let (t0, t1) = n.domain();
            let mut best = f64::INFINITY;
            let mut y = 0.0;
            for i in 0..=200 {
                let p = n.point(t0 + (t1 - t0) * i as f64 / 200.0);
                let d = (p[2] - 1.25).abs();
                if d < best {
                    best = d;
                    y = p[1];
                }
            }
            y
        };
        assert!(y_near(&forward) > 0.0);
        assert!(y_near(&rev) < 0.0);
    }

    #[test]
    fn helix_around_circular_rail_keeps_radius() {
        let mut a = four_views();
        // The Circle command's exact rational circle (#220), radius 10 at the origin.
        typed(&mut a, "Circle\n0,0,0\n10\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        let rail = match &a.scene.doc.objects[0].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("the rail is not a curve: {g:?}"),
        };
        let rail_name = a.scene.doc.objects[0].id_string();
        typed(
            &mut a,
            &format!("Helix\nAroundCurve\nTurns=6\n{rail_name}\n1.5\n\n"),
        );
        assert!(
            last(&a).starts_with("Created Helix1 (6 turns, pitch "),
            "{}",
            last(&a)
        );
        let c = curve_at(&a, 1);
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (t0, t1) = n.domain();
        let rn = Nurbs::new(rail.order, &rail.knots, &rail.cvs, rail.rational).unwrap();
        let (rt0, rt1) = rn.domain();
        // The initial radial: the CPlane X axis (else Y) projected perpendicular to
        // the circle's start tangent -- `_around_radial_direction`'s first usable
        // candidate (no hint was picked). The planner normalises it, so the start
        // sits at rail-start + unit(radial) * radius.
        let [rp0, rtan, _] = rn.derivatives(rt0);
        let t_sq = dot(rtan, rtan);
        let radial = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
            .into_iter()
            .find_map(|d| {
                let k = dot(d, rtan) / t_sq;
                let p = [0, 1, 2].map(|j| d[j] - rtan[j] * k);
                (dot(p, p) > 1e-20).then_some(p)
            })
            .expect("a usable radial");
        let norm = (radial[0] * radial[0] + radial[1] * radial[1] + radial[2] * radial[2]).sqrt();
        let expected = [0, 1, 2].map(|j| rp0[j] + radial[j] / norm * 1.5);
        assert!(text::dist(n.point(t0), expected) < 1e-6);
        // Radius preservation: every sample sits 1.5 from the circular rail.
        for i in 0..=400 {
            let p = n.point(t0 + (t1 - t0) * i as f64 / 400.0);
            let d = (0..=720)
                .map(|k| text::dist(p, rn.point(rt0 + (rt1 - rt0) * k as f64 / 720.0)))
                .fold(f64::INFINITY, f64::min);
            assert!((d - 1.5).abs() < 0.03, "sample {i}: d={d}");
        }
    }

    #[test]
    fn helix_around_curve_refusals() {
        let mut a = four_views();
        // The option surface: AroundCurve is offered at the first prompt; the default
        // flow is untouched without it.
        typed(&mut a, "Helix\n");
        assert!(
            last(&a).starts_with("Start of axis ( Vertical  AroundCurve "),
            "{}",
            last(&a)
        );
        // Chosen before the axis start: the axis prompts are replaced.
        typed(&mut a, "AroundCurve\n");
        assert!(said(&a, "Helix: AroundCurve -- select a spine curve"));
        // Vertical is refused in both orders.
        typed(&mut a, "Vertical\n");
        assert!(said(
            &a,
            "Helix: Vertical cannot be combined with AroundCurve"
        ));
        typed(&mut a, "\u{1b}");
        typed(&mut a, "Helix\n0,0,0\nAroundCurve\n");
        assert!(said(
            &a,
            "Helix: AroundCurve must be chosen before the axis start"
        ));
        typed(&mut a, "\u{1b}");
        typed(&mut a, "Helix\nVertical\nAroundCurve\n");
        assert!(said(
            &a,
            "Helix: AroundCurve cannot be combined with Vertical"
        ));
        typed(&mut a, "\u{1b}");
        // An empty selection at the curve step stays (Esc cancels).
        typed(&mut a, "Helix\nAroundCurve\n\n");
        assert!(said(
            &a,
            "Helix: no curve selected -- select a curve, then press Enter"
        ));
        // A name that is not in the document.
        typed(&mut a, "NoSuchCurve\n");
        assert!(said(&a, "Helix: no curve named 'NoSuchCurve'"));
        typed(&mut a, "\u{1b}");
        // A non-curve object: refused by name.
        typed(&mut a, "Point\n0,0,0\n");
        let point_name = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("Helix\nAroundCurve\n{point_name}\n"));
        assert!(said(
            &a,
            &format!("Helix: {point_name} is not a curve -- select a curve")
        ));
        typed(&mut a, "\u{1b}");
        // Spiral: Flat is refused in both orders.
        typed(&mut a, "Spiral\nAroundCurve\nFlat\n");
        assert!(said(&a, "Spiral: Flat cannot be combined with AroundCurve"));
        typed(&mut a, "\u{1b}");
        typed(&mut a, "Spiral\nFlat\nAroundCurve\n");
        assert!(said(&a, "Spiral: AroundCurve cannot be combined with Flat"));
    }

    #[test]
    fn helix_around_curve_picks_the_rail_in_the_viewport() {
        let mut a = four_views();
        rail(&mut a);
        typed(&mut a, "Helix\nAroundCurve\n");
        // A click on the rail feeds its id -- the runner's Objects-branch convention.
        a.scene.active = 0;
        let (x, y) = snap::project(&a.scene.views[0].camera, [0.0, 0.0, 5.0]).unwrap();
        a.click(x, y);
        assert!(
            last(&a).starts_with("Radius and start point"),
            "{}",
            last(&a)
        );
        typed(&mut a, "2\n\n");
        assert!(last(&a).starts_with("Created Helix1 ("), "{}", last(&a));
    }

    #[test]
    fn handlecurve_builds_the_c1_bezier_chain() {
        let mut a = four_views();
        typed(&mut a, "HandleCurve\n");
        assert_eq!(
            last(&a),
            "Curve point ( AutoClose=No  PersistentClose=No  Undo ):"
        );
        typed(&mut a, "0,0,0\n1,1,0\n4,0,0\n5,1,0\n\n");
        assert_eq!(last(&a), "Created HandleCurve1 (C1 cubic NURBS)");
        let c = curve_at(&a, 0);
        assert_eq!((c.order, c.cvs.len() / 4), (4, 4));
        // Open chain: A0, H0, reflected H1 about A1, A1.
        assert_eq!(&c.cvs[4..7], &[1.0, 1.0, 0.0]);
        assert_eq!(&c.cvs[8..11], &[3.0, -1.0, 0.0]);
    }

    #[test]
    fn every_command_previews_at_the_cursor() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "InterpCrv\n0,0,0\n4,4,0\n");
        top_cursor(&mut a, [8.0, 0.0, 0.0]);
        assert!(ghost_has(&a, [4.0, 4.0, 0.0]) && ghost_has(&a, [8.0, 0.0, 0.0]));
        assert!(a.scene.doc.objects.is_empty());
        typed(&mut a, "\u{1b}Parabola\n0,1,0\n0,5,0\n");
        top_cursor(&mut a, [2.0, 1.0, 0.0]);
        assert!(ghost_has(&a, [0.0, 0.0, 0.0]), "the vertex");
        assert!(ghost_has(&a, [-2.0, 1.0, 0.0]), "the other end");
        typed(&mut a, "\u{1b}Helix\nTurns=1\n0,0,0\n0,0,4\n");
        top_cursor(&mut a, [3.0, 0.0, 0.0]);
        assert!(ghost_has(&a, [0.0, 3.0, 0.0]), "a quarter turn");
        typed(&mut a, "\u{1b}HandleCurve\n0,0,0\n1,1,0\n4,0,0\n");
        top_cursor(&mut a, [5.0, 1.0, 0.0]);
        assert!(ghost_has(&a, [2.0, 0.0, 0.0]), "the live span");
        assert!(a.scene.doc.objects.is_empty());
    }

    /// Session::curve_preview's remaining variants (preview.py `_variant_preview`,
    /// `preview_polygon` Edge, `preview_arraypolar`).
    #[test]
    fn polygon_star_previews_both_stages() {
        let mut a = four_views();
        a.scene.active = 0;
        // Star stage 1: the live polygon with a corner at the cursor (NumSides=4).
        typed(&mut a, "Polygon\nNumSides\n4\nStar\n0,0,0\n");
        top_cursor(&mut a, [4.0, 0.0, 0.0]);
        assert!(ghost_has(&a, [0.0, 4.0, 0.0]), "{}", a.prompt());
        // Stage 2: alternating radii, the inner corner at the cursor's radius.
        typed(&mut a, "4,0,0\n");
        top_cursor(&mut a, [1.0, 1.0, 0.0]);
        assert!(ghost_has(&a, [-1.0, 1.0, 0.0]), "{}", a.prompt());
    }

    #[test]
    fn polygon_edge_previews_the_polygon_on_the_edge() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Polygon\nNumSides\n4\nEdge\n0,0,0\n");
        top_cursor(&mut a, [4.0, 0.0, 0.0]);
        assert!(ghost_has(&a, [4.0, 4.0, 0.0]), "{}", a.prompt());
        assert!(ghost_has(&a, [0.0, 4.0, 0.0]));
    }

    #[test]
    fn ellipse_diameter_and_foci_preview_the_ellipse() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Ellipse\nDiameter\n-4,0,0\n4,0,0\n");
        top_cursor(&mut a, [0.0, 2.0, 0.0]);
        assert!(ghost_has(&a, [0.0, -2.0, 0.0]), "{}", a.prompt());
        // FromFoci: foci (+-3, 0), the cursor on the curve at (5, 0): b = 4.
        typed(&mut a, "\u{1b}Ellipse\nFromFoci\n-3,0,0\n3,0,0\n");
        top_cursor(&mut a, [5.0, 0.0, 0.0]);
        assert!(ghost_has(&a, [0.0, 4.0, 0.0]), "{}", a.prompt());
        assert!(a.scene.doc.objects.is_empty());
    }

    #[test]
    fn arraypolar_previews_its_angle_guide() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n1,0,0\n2,0,0\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "ArrayPolar\n0,0,0\n4\n");
        top_cursor(&mut a, [5.0, 0.0, 0.0]);
        assert!(ghost_has(&a, [0.0, 5.0, 0.0]), "{}", a.prompt());
        assert!(ghost_has(&a, [-5.0, 0.0, 0.0]));
    }

    /// NEW: Array previews the cell rectangle, then the copies at their places.
    #[test]
    fn array_previews_the_cell_then_the_copies() {
        let mut a = four_views();
        a.scene.active = 0;
        typed(&mut a, "Line\n0,0,0\n1,0,0\n");
        a.scene.selected = vec![0];
        a.sync();
        typed(&mut a, "Array\n3\n2\n1\n0,0,0\n");
        top_cursor(&mut a, [2.0, 1.0, 0.0]);
        assert!(ghost_has(&a, [2.0, 0.0, 0.0]), "{}", a.prompt());
        assert!(ghost_has(&a, [0.0, 1.0, 0.0]));
        typed(&mut a, "2,1,0\n");
        top_cursor(&mut a, [7.0, 7.0, 0.0]);
        assert!(ghost_has(&a, [5.0, 0.0, 0.0]), "{}", a.prompt());
        assert!(ghost_has(&a, [5.0, 1.0, 0.0]));
        assert_eq!(a.scene.doc.objects.len(), 1);
        typed(&mut a, "\n");
        assert_eq!(a.scene.doc.objects.len(), 6);
    }

    /// #1303: Parabola3Pt (ThroughPoint) is ONE exact quadratic through start, the
    /// picked point and end; MarkFocus adds the focus in the SAME Undo step.
    #[test]
    fn parabola3pt_is_one_exact_quadratic_through_its_picks() {
        let mut a = four_views();
        typed(
            &mut a,
            "Parabola3Pt\nMarkFocus=Yes\n-2,4,0\n1,1,0\n2,4,0\n2,10,0\n",
        );
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.ends_with("(exact quadratic)")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 2);
        let c = curve_at(&a, 0);
        assert_eq!((c.order, c.cvs.len() / 4), (3, 3));
        for p in [[-2.0, 4.0, 0.0], [1.0, 1.0, 0.0], [2.0, 4.0, 0.0]] {
            assert!(on_curve(&c, p) < 1e-9, "{p:?}");
        }
        // y = x^2: the focus is (0, 1/4).
        let Geometry::Point(f) = a.scene.doc.objects[1].geometry else {
            panic!("the focus point")
        };
        assert!(text::dist(f, [0.0, 0.25, 0.0]) < 1e-9, "{f:?}");
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty(), "one Undo removes both");
    }

    /// PickOrder EndsFirst reorders the picks; Mode is refused once a point is down.
    #[test]
    fn parabola3pt_pick_order_and_mode_guard() {
        let mut a = four_views();
        typed(
            &mut a,
            "Parabola3Pt\nPickOrder=EndsFirst\nMode=Vertex\n-2,4,0\n2,4,0\n0,0,0\n",
        );
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|l| l.ends_with("(exact quadratic)")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        let c = curve_at(&a, 0);
        assert!(
            on_curve(&c, [1.0, 1.0, 0.0]) < 1e-9,
            "the vertex parabola is y = x^2"
        );
        typed(&mut a, "Parabola3Pt\n0,0,0\nMode=Focus\n");
        assert!(said(
            &a,
            "Parabola3Pt: Mode must be set before picking points"
        ));
    }

    /// Hyperbola ShowAsymptotes (reference help): at the end step the preview holds
    /// the two asymptotes, y = +-(b/a) x through the center; committing adds none.
    #[test]
    fn hyperbola_show_asymptotes_previews_both_lines() {
        let mut a = four_views();
        typed(&mut a, "Hyperbola\nShowAsymptotes=Yes\n0,0,0\n5,0,0\n");
        let rows = a.curve3_preview([5.0, 5.333333333333333, 0.0]).unwrap();
        assert_eq!(rows.len(), 3, "rubber line + two asymptotes: {rows:?}");
        let mut slopes: Vec<f64> = rows[1..]
            .iter()
            .map(|l| {
                let (p, q) = (l[0], l[1]);
                assert!(p[0].hypot(p[1]) > 0.0);
                // Through the center: p and q are opposite.
                assert!((p[0] + q[0]).abs() < 1e-9 && (p[1] + q[1]).abs() < 1e-9);
                (q[1] - p[1]) / (q[0] - p[0])
            })
            .collect();
        slopes.sort_by(f64::total_cmp);
        assert!((slopes[0] + 4.0 / 3.0).abs() < 1e-9, "{slopes:?}");
        assert!((slopes[1] - 4.0 / 3.0).abs() < 1e-9, "{slopes:?}");
        typed(&mut a, "5,5.333333333333333,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "the asymptotes are not added");
        // Off: only the rubber line.
        typed(&mut a, "Hyperbola\n0,0,0\n5,0,0\n");
        assert_eq!(a.curve3_preview([5.0, 5.3, 0.0]).unwrap().len(), 1);
    }

    /// Hyperbola (center, focus, end) is one exact RATIONAL quadratic; BothBranches and
    /// MarkFoci add the mirrored branch and both foci as ONE Undo step.
    #[test]
    fn hyperbola_is_exact_rational_and_one_undo_step() {
        let mut a = four_views();
        // x^2/9 - y^2/16 = 1 (c = 5): at x = 5, y = 16/3.
        typed(
            &mut a,
            "Hyperbola\nBothBranches=Yes\nMarkFoci=Yes\n0,0,0\n5,0,0\n5,5.333333333333333,0\n",
        );
        assert!(
            said(
                &a,
                "Created 2 hyperbola branches (A=3, B=4, exact rational)"
            ),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(a.scene.doc.objects.len(), 4);
        let c = curve_at(&a, 0);
        assert!(c.rational && c.order == 3 && c.cvs.len() == 12);
        assert!(on_curve(&c, [3.0, 0.0, 0.0]) < 1e-6, "through the vertex");
        let other = curve_at(&a, 1);
        assert!(
            on_curve(&other, [-3.0, 0.0, 0.0]) < 1e-6,
            "the mirrored branch"
        );
        typed(&mut a, "Undo\n");
        assert!(a.scene.doc.objects.is_empty());
        // Default with the end on the axis returns silently and makes nothing.
        typed(&mut a, "Hyperbola\n0,0,0\n5,0,0\n8,0,0\n");
        assert!(a.scene.doc.objects.is_empty());
        typed(&mut a, "Hyperbola\nFromFoci\n");
        assert!(said(&a, "Hyperbola: FromFoci construction"));
    }
}
