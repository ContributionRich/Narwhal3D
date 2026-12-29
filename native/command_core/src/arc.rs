//! Native `Arc` command family (#322): step/option policy, mode transitions and
//! exact three-point arc geometry on the active CPlane.
//!
//! Native variants (port of `narwhal3d/commands.py::ArcCmd`):
//! - `Center` (default): Center of arc -> Start of arc -> End point or angle
//!   (typed sweep angle in `(-360, 0) U (0, 360)` degrees or end point projected onto
//!   the active CPlane).
//! - `StartPoint`: Start of arc -> End of arc -> Point on arc (3D arc through three points).
//! - `ThroughPoint`: continues `StartPoint` before the end point is picked; refused otherwise.
//! - `Direction`: Start of arc -> Direction at start -> End of arc (exact tangent start).
//! - `Midpoint`: Midpoint of arc -> End of arc -> Point on arc (symmetric arc from exact
//!   3D circumcenter).
//!
//! Compatibility path (handed to the host with `Error::Unsupported` before the first point):
//! - `Tangent`: requires document curve picking and the tangent-circle solver.
//!
//! Option toggles/values are owned by the shared protocol state and reflected in prompts;
//! exact curve construction is emitted as `Payload::CreateArc(start, on_arc, end)`.
//! `guard_options` keeps every confirmed option honest (BH-0004):
//! - `Clockwise` / `Counterclockwise` (MEASURED, the reference Arc help: "Draws the arc in a
//!   clockwise direction from the start point") choose the Center flow's sweep direction
//!   and are mutually exclusive. The other flows are fixed by their picked points, so the
//!   toggles are refused there by name.
//! - `Deformable` (MEASURED: a degree-3 NURBS approximation) is refused by name: not
//!   implemented yet, and never confirmed as applied.
//! - `Radius` belongs to the `Tangent` flow (MEASURED); the host replays it on hand-off,
//!   so it is stored, and the reply says it is used only by Tangent.
use crate::engine::Error;
use crate::protocol::{
    Arg, Descriptor, Next, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

/// The `Length` option's index in the descriptor (last).
const OPT_LENGTH: usize = 10;

impl ArcFlow {
    /// The Center flow, with or without `Length` chosen.
    pub fn is_center(self) -> bool {
        matches!(self, ArcFlow::Center | ArcFlow::CenterLength)
    }
}

/// Active native construction flow for `Arc`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArcFlow {
    #[default]
    Center,
    /// `Center` after `Length` at its end step: the typed number is the arc length.
    CenterLength,
    StartPoint,
    Direction,
    Midpoint,
}

/// MEASURED `ArcCmd` descriptor (steps and options in declaration order).
pub fn descriptor() -> Arc<Descriptor> {
    static ARC: OnceLock<Arc<Descriptor>> = OnceLock::new();
    ARC.get_or_init(|| {
        let mode = |name: &str| OptionSpec {
            name: name.into(),
            kind: OptionKind::Mode,
            default: None,
        };
        let toggle = |name: &str| OptionSpec {
            name: name.into(),
            kind: OptionKind::Toggle,
            default: Some(Value::Bool(false)),
        };
        Arc::new(Descriptor {
            name: "Arc".into(),
            steps: vec![
                ("Center of arc:".into(), StepKind::Point),
                ("Start of arc:".into(), StepKind::Point),
                ("End point or angle:".into(), StepKind::DistanceOrPoint),
            ],
            variable_points: false,
            options: vec![
                mode("Center"),
                mode("Midpoint"),
                toggle("Deformable"),
                mode("StartPoint"),
                mode("Direction"),
                mode("ThroughPoint"),
                mode("Tangent"),
                OptionSpec {
                    name: "Radius".into(),
                    kind: OptionKind::NumberValue,
                    default: None,
                },
                toggle("Counterclockwise"),
                toggle("Clockwise"),
                // Documented: the end step of the Center flow offers Length.
                mode("Length"),
                // MEASURED (reference first prompt); not built yet, refused by name.
                mode("Extension"),
            ],
            preselect_names: 0,
            cancel_on_empty_set: false,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: vec![
                // MEASURED (reference): "Center of arc ( Deformable  StartPoint  Tangent
                // Extension )"; the other flow options stay typeable.
                vec![2, 3, 6, OPT_LENGTH + 1],
                (0..OPT_LENGTH).collect(),
                (0..=OPT_LENGTH).collect(),
            ],
        })
    })
    .clone()
}

/// Prompt base string for the current flow and step index.
pub fn step_prompt(flow: ArcFlow, step_index: usize) -> Option<&'static str> {
    let prompts: [&str; 3] = match flow {
        ArcFlow::Center => ["Center of arc:", "Start of arc:", "End point or angle:"],
        ArcFlow::CenterLength => ["Center of arc:", "Start of arc:", "Arc length:"],
        ArcFlow::StartPoint => ["Start of arc:", "End of arc:", "Point on arc:"],
        ArcFlow::Direction => ["Start of arc:", "Direction at start:", "End of arc:"],
        ArcFlow::Midpoint => ["Midpoint of arc:", "End of arc:", "Point on arc:"],
    };
    prompts.get(step_index).copied()
}

/// Handle a MODE option selection for `Arc`.
///
/// Returns `Err(Error::Unsupported)` when `Tangent` is chosen before the first point
/// so the host compatibility path can take over without changing session state.
pub fn handle_mode(flow: &mut ArcFlow, protocol: &mut Protocol, mode: &str) -> Result<Step, Error> {
    let target = match mode {
        "Center" => Some(ArcFlow::Center),
        "StartPoint" => Some(ArcFlow::StartPoint),
        "Direction" => Some(ArcFlow::Direction),
        "Midpoint" => Some(ArcFlow::Midpoint),
        _ => None,
    };
    if let Some(next_flow) = target {
        if !protocol.args.is_empty() {
            return Ok(Step {
                message: Some(format!("Arc: {mode} is chosen before the first point")),
                next: Next::Continue,
                clear_selection: false,
            });
        }
        *flow = next_flow;
        let last_kind = if next_flow == ArcFlow::Center {
            None
        } else {
            Some(StepKind::Point)
        };
        protocol.set_last_step_kind(last_kind);
        return Ok(Step {
            message: Some(format!("Arc: {mode} mode")),
            next: Next::Continue,
            clear_selection: false,
        });
    }
    if mode == "Length" {
        if *flow == ArcFlow::Center && protocol.step_index == 2 {
            *flow = ArcFlow::CenterLength;
            return Ok(refuse(
                "Arc: type the arc length (negative sweeps the other way)".into(),
            ));
        }
        let message = if !flow.is_center() {
            "Arc: Length applies to the Center flow"
        } else if *flow == ArcFlow::CenterLength {
            "Arc: Length is already chosen; type the arc length"
        } else {
            "Arc: Length is chosen at the end point or angle prompt"
        };
        return Ok(refuse(message.into()));
    }
    if mode == "ThroughPoint" {
        let message = if *flow != ArcFlow::StartPoint {
            "Arc: ThroughPoint follows StartPoint; choose StartPoint first"
        } else if protocol.step_index > 1 {
            "Arc: ThroughPoint is chosen before the end of the arc"
        } else {
            "Arc: ThroughPoint -- pick the end, then a point the arc passes through"
        };
        return Ok(Step {
            message: Some(message.into()),
            next: Next::Continue,
            clear_selection: false,
        });
    }
    if mode == "Tangent" {
        if protocol.args.is_empty() {
            return Err(Error::Unsupported);
        }
        return Ok(Step {
            message: Some("Arc: Tangent is chosen before the first point".into()),
            next: Next::Continue,
            clear_selection: false,
        });
    }
    Ok(Step {
        message: Some(format!("Arc: the {mode} option is not implemented yet")),
        next: Next::Continue,
        clear_selection: false,
    })
}

/// Validate a typed sweep angle at step 2 of `Center` flow.
///
/// MEASURED `ArcCmd._parse_distance`: an angle outside `(-360, 0) U (0, 360)` re-prompts
/// step 2 without ending the command.
pub fn validate_angle_step(flow: ArcFlow, protocol: &mut Protocol) -> Option<Step> {
    if flow == ArcFlow::CenterLength {
        return validate_length_step(protocol);
    }
    if flow != ArcFlow::Center {
        return None;
    }
    if let Some(&Arg::Number(angle)) = protocol.args.get(2) {
        if !angle.is_finite() || angle == 0.0 || angle.abs() >= 360.0 {
            protocol.retract();
            return Some(Step {
                message: Some("Arc: the angle must be between -360 and 360 degrees, not 0".into()),
                next: Next::Continue,
                clear_selection: false,
            });
        }
    }
    None
}

/// `Length`: a non-zero arc length shorter than the whole circle (OURS: a length of a
/// full turn or more would be a closed circle, which is the Circle command's job).
fn validate_length_step(protocol: &mut Protocol) -> Option<Step> {
    let (Some(Arg::Point(c)), Some(Arg::Point(st)), Some(&Arg::Number(len))) = (
        protocol.args.first(),
        protocol.args.get(1),
        protocol.args.get(2),
    ) else {
        return None;
    };
    let r = sub(*st, *c);
    let r = dot(r, r).sqrt();
    if !len.is_finite() || len == 0.0 || len.abs() >= 2.0 * PI * r {
        protocol.retract();
        return Some(refuse(
            "Arc: the length must be non-zero and shorter than the full circle".into(),
        ));
    }
    None
}

/// Whether the stored direction toggles ask for a clockwise sweep.
pub fn clockwise(protocol: &Protocol) -> bool {
    matches!(protocol.option_value("Clockwise"), Some(Value::Bool(true)))
}

fn option_changed(before: &Protocol, after: &Protocol, name: &str) -> bool {
    before.option_value(name) != after.option_value(name)
}

fn refuse(message: String) -> Step {
    Step {
        message: Some(message),
        next: Next::Continue,
        clear_selection: false,
    }
}

/// Keep Arc's option replies truthful after one line was fed (BH-0004).
///
/// `before` is the protocol state before the line, `after` the state it produced.
/// Returns the replacement step when an option change must be refused or explained.
pub fn guard_options(flow: ArcFlow, before: &Protocol, after: &mut Protocol, step: Step) -> Step {
    if option_changed(before, after, "Deformable") {
        let previous = before
            .option_value("Deformable")
            .cloned()
            .unwrap_or(Value::Bool(false));
        after.set_option_value("Deformable", previous);
        return refuse("Arc: the Deformable option is not implemented yet".into());
    }
    for (name, other) in [
        ("Clockwise", "Counterclockwise"),
        ("Counterclockwise", "Clockwise"),
    ] {
        if !option_changed(before, after, name) {
            continue;
        }
        if !flow.is_center() {
            let previous = before
                .option_value(name)
                .cloned()
                .unwrap_or(Value::Bool(false));
            after.set_option_value(name, previous);
            return refuse(format!(
                "Arc: {name} applies to the Center flow; this flow's direction is set by its points"
            ));
        }
        if matches!(after.option_value(name), Some(Value::Bool(true))) {
            after.set_option_value(other, Value::Bool(false));
        }
        return step;
    }
    if option_changed(before, after, "Radius") {
        if let (Some(Value::Number(_)), Some(confirmed)) =
            (after.option_value("Radius"), step.message.as_deref())
        {
            return refuse(format!(
                "{confirmed} (used by Tangent; choose Tangent to draw a tangent arc)"
            ));
        }
    }
    step
}

/// Compute exact three-point arc `[start, on_arc, end]` in world coordinates for the
/// active native flow. `clockwise` reverses the Center flow's sweep; the other flows
/// are fixed by their points and refuse it.
pub fn compute_arc(
    flow: ArcFlow,
    args: &[Arg],
    cplane_z: [f64; 3],
    clockwise: bool,
) -> Result<[[f64; 3]; 3], String> {
    if clockwise && !flow.is_center() {
        return Err("Arc: Clockwise applies to the Center flow only".into());
    }
    let pts = match flow {
        ArcFlow::Center => center_arc(args, cplane_z, clockwise, false)?,
        ArcFlow::CenterLength => center_arc(args, cplane_z, clockwise, true)?,
        ArcFlow::StartPoint => start_point_arc(args)?,
        ArcFlow::Direction => direction_arc(args)?,
        ArcFlow::Midpoint => midpoint_arc(args)?,
    };
    if !pts.iter().all(|p| p.iter().all(|coord| coord.is_finite())) {
        return Err("Arc: the arc is not finite".into());
    }
    let e1 = sub(pts[1], pts[0]);
    let e2 = sub(pts[2], pts[0]);
    let c = cross(e1, e2);
    if dot(c, c) < 1e-18 {
        return Err("Arc: the three points are collinear and cannot define an arc".into());
    }
    Ok(pts)
}

fn center_arc(
    args: &[Arg],
    z: [f64; 3],
    clockwise: bool,
    by_length: bool,
) -> Result<[[f64; 3]; 3], String> {
    let (Some(Arg::Point(center)), Some(Arg::Point(start)), Some(end)) =
        (args.first(), args.get(1), args.get(2))
    else {
        return Err("Arc: missing Center mode arguments".into());
    };
    let d0_raw = sub(*start, *center);
    let proj = dot(d0_raw, z);
    let d0 = [
        d0_raw[0] - proj * z[0],
        d0_raw[1] - proj * z[1],
        d0_raw[2] - proj * z[2],
    ];
    let r = dot(d0, d0).sqrt();
    if !r.is_finite() || r <= 1e-12 {
        return Err("Arc: the start point is at the center".into());
    }
    let u = [d0[0] / r, d0[1] / r, d0[2] / r];
    let v = cross(z, u);
    let phi = match end {
        // Arc length along the radius at the start: sweep = length / r (exact).
        Arg::Number(len) if by_length => {
            if !(len.is_finite() && *len != 0.0 && len.abs() < 2.0 * PI * r) {
                return Err(
                    "Arc: the length must be non-zero and shorter than the full circle".into(),
                );
            }
            len / r
        }
        Arg::Number(deg) => deg.to_radians(),
        Arg::Point(end_pt) => {
            let de = sub(*end_pt, *center);
            let du = dot(de, u);
            let dv = dot(de, v);
            let angle = dv.datan2(du).rem_euclid(2.0 * PI);
            if angle <= 1e-12 || du.dhypot(dv) <= 1e-12 {
                return Err("Arc: the end point gives no angle from the start".into());
            }
            angle
        }
        _ => return Err("Arc: invalid end point or angle".into()),
    };
    // Clockwise: a typed angle sweeps the other way round; a picked end keeps its
    // position and the arc takes the complementary (clockwise) way to it.
    let phi = match (clockwise, end) {
        (false, _) => phi,
        (true, Arg::Number(_)) => -phi,
        (true, _) => phi - 2.0 * PI,
    };
    let start_p = sweep(*center, u, v, r, 0.0);
    let mid_p = sweep(*center, u, v, r, phi * 0.5);
    let end_p = sweep(*center, u, v, r, phi);
    Ok([start_p, mid_p, end_p])
}

fn start_point_arc(args: &[Arg]) -> Result<[[f64; 3]; 3], String> {
    let (Some(Arg::Point(start)), Some(Arg::Point(end)), Some(Arg::Point(on_arc))) =
        (args.first(), args.get(1), args.get(2))
    else {
        return Err("Arc: missing StartPoint mode arguments".into());
    };
    Ok([*start, *on_arc, *end])
}

fn direction_arc(args: &[Arg]) -> Result<[[f64; 3]; 3], String> {
    let (Some(Arg::Point(start)), Some(Arg::Point(direction)), Some(Arg::Point(end))) =
        (args.first(), args.get(1), args.get(2))
    else {
        return Err("Arc: missing Direction mode arguments".into());
    };
    let t = normalize(sub(*direction, *start));
    let c = sub(*end, *start);
    let cc = dot(c, c);
    let Some(t) = t else {
        return Err("Arc: the direction and the end must differ from the start".into());
    };
    if cc <= 1e-24 {
        return Err("Arc: the direction and the end must differ from the start".into());
    }
    let ct = dot(c, t);
    let n_raw = [c[0] - ct * t[0], c[1] - ct * t[1], c[2] - ct * t[2]];
    let nl = dot(n_raw, n_raw).sqrt();
    if !nl.is_finite() || nl <= 1e-12 * cc.sqrt() {
        return Err("Arc: the end lies on the start direction, so the arc would be a line".into());
    }
    let n = [n_raw[0] / nl, n_raw[1] / nl, n_raw[2] / nl];
    let cn = dot(c, n);
    let r = cc / (2.0 * cn);
    let center = [
        start[0] + r * n[0],
        start[1] + r * n[1],
        start[2] + r * n[2],
    ];
    let u = [-n[0], -n[1], -n[2]];
    let theta = cn.datan2(ct);
    Ok([
        *start,
        sweep(center, u, t, r, theta),
        sweep(center, u, t, r, 2.0 * theta),
    ])
}

fn midpoint_arc(args: &[Arg]) -> Result<[[f64; 3]; 3], String> {
    let (Some(Arg::Point(mid)), Some(Arg::Point(end)), Some(Arg::Point(on_arc))) =
        (args.first(), args.get(1), args.get(2))
    else {
        return Err("Arc: missing Midpoint mode arguments".into());
    };
    // Exact 3D circumcenter of (mid, on_arc, end).
    let a = sub(*on_arc, *mid);
    let b = sub(*end, *mid);
    let n = cross(a, b);
    let nn = dot(n, n);
    let aa = dot(a, a);
    let bb = dot(b, b);
    if !nn.is_finite() || nn <= 1e-24 * (aa * bb).max(1e-300) {
        return Err("Arc: the midpoint, end and point on arc must not be collinear".into());
    }
    let bn = cross(b, n);
    let na = cross(n, a);
    let inv = 0.5 / nn;
    let center = [
        mid[0] + (aa * bn[0] + bb * na[0]) * inv,
        mid[1] + (aa * bn[1] + bb * na[1]) * inv,
        mid[2] + (aa * bn[2] + bb * na[2]) * inv,
    ];
    let Some(u) = normalize(sub(*mid, center)) else {
        return Err("Arc: the midpoint, end and point on arc must not be collinear".into());
    };
    let e = sub(*end, center);
    let r = dot(e, e).sqrt();
    if !r.is_finite() || r <= 1e-12 {
        return Err("Arc: the midpoint, end and point on arc must not be collinear".into());
    }
    let along = dot(e, u);
    if along <= -r * (1.0 - 1e-12) {
        return Err(
            "Arc: the end is opposite the midpoint, so the arc would be a whole circle".into(),
        );
    }
    let start = [
        center[0] + 2.0 * along * u[0] - e[0],
        center[1] + 2.0 * along * u[1] - e[1],
        center[2] + 2.0 * along * u[2] - e[2],
    ];
    let p = sub(*on_arc, center);
    if dot(p, u) < along - 1e-9 * r {
        return Err(
            "Arc: the point on arc must lie between the start and the end of the arc".into(),
        );
    }
    Ok([start, *mid, *end])
}

fn sweep(center: [f64; 3], u: [f64; 3], v: [f64; 3], r: f64, phi: f64) -> [f64; 3] {
    let (c, s) = (phi.dcos(), phi.dsin());
    [
        center[0] + r * (c * u[0] + s * v[0]),
        center[1] + r * (c * u[1] + s * v[1]),
        center[2] + r * (c * u[2] + s * v[2]),
    ]
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f64; 3]) -> Option<[f64; 3]> {
    let len = dot(v, v).sqrt();
    if !len.is_finite() || len <= 1e-12 {
        return None;
    }
    Some([v[0] / len, v[1] / len, v[2] / len])
}
