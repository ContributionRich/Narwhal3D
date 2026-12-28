//! Native `Ellipse` command family (#323).
//!
//! Owns the step/option policy, mode transitions, prompt selection, and exact
//! axis computation for `Ellipse`:
//! - Default (center, end of first axis, end of second axis)
//! - `Corner` (two opposite corners of the enclosing CPlane-aligned rectangle)
//! - `Diameter` (start/end of first axis, end of second axis)
//! - `Vertical` (vertical plane containing the active CPlane normal)
//! - `FromFoci` (first focus, second focus, point on ellipse) + `MarkFoci` toggle
//! - `Diameter` + `Vertical` (MEASURED `Start of first axis ( Vertical ):`): the
//!   diameter ellipse standing on the construction plane
//! - `Deformable`: listed bare (MEASURED `( Deformable  Vertical ... )`) but refused by
//!   name -- the NURBS approximation it asks for is not implemented (BH-0008)
//!
//! `AroundCurve` is handed off (`Error::Unsupported` before the first point) to
//! the host compatibility path, which resolves the target curve and reuses
//! `native/pure_core/src/ellipse_around_curve.rs`; after the first point is
//! picked, `AroundCurve` is refused natively with the same message as the other
//! modes.
//!
//! Zero panics in production paths. Geometry creation stays in the host's exact
//! producer (`bridge.make_ellipse` / `bridge.make_point` for `MarkFoci`).
use crate::engine::Error;
use crate::protocol::{Arg, CPlane, Descriptor, OptionKind, OptionSpec, StepKind, Value};
use crate::text;
use narwhal_pure_core::detmath::DetMath;
use std::sync::{Arc, OnceLock};

const EPS_AXIS: f64 = 1e-9;
const EPS_CORNER: f64 = 1e-12;
const EPS_DOT_SQ: f64 = 1e-24;

/// Active construction mode for an `Ellipse` session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Default,
    Vertical,
    Corner,
    Diameter,
    /// `Diameter`, then its `Vertical` sub-option.
    DiameterVertical,
    FromFoci,
}

/// Option indices in [`descriptor`].
pub const OPT_DEFORMABLE: usize = 0;
pub const OPT_VERTICAL: usize = 1;
pub const OPT_CORNER: usize = 2;
pub const OPT_DIAMETER: usize = 3;
pub const OPT_FROM_FOCI: usize = 4;
pub const OPT_MARK_FOCI: usize = 5;
pub const OPT_AROUND_CURVE: usize = 6;

const FIRST_STEP: [usize; 6] = [
    OPT_DEFORMABLE,
    OPT_VERTICAL,
    OPT_CORNER,
    OPT_DIAMETER,
    OPT_FROM_FOCI,
    OPT_AROUND_CURVE,
];

/// The options listed at `step_index` of `mode`, in prompt order. MEASURED: the centre
/// prompt lists [`FIRST_STEP`] (MarkFoci is NOT there), `End of first axis ( Corner )`,
/// `End of second axis:` bare; Diameter `Start of first axis ( Vertical )` then bare
/// prompts; FromFoci lists `( MarkFoci=No )` at all three prompts. DERIVED (no capture):
/// Vertical and Corner keep the centre list first, and list nothing afterwards (a mode
/// is chosen before the first point). Hidden options still answer when typed.
pub fn shown_options(mode: Mode, step_index: usize) -> &'static [usize] {
    match (mode, step_index) {
        (Mode::FromFoci, _) => &[OPT_MARK_FOCI],
        (Mode::Diameter | Mode::DiameterVertical, 0) => &[OPT_VERTICAL],
        (Mode::Default | Mode::Vertical | Mode::Corner, 0) => &FIRST_STEP,
        (Mode::Default, 1) => &[OPT_CORNER],
        _ => &[],
    }
}

/// Exact world-space ellipse parameters emitted by `CreateEllipse`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EllipseGeometry {
    pub center: [f64; 3],
    pub axis1: [f64; 3],
    pub axis2: [f64; 3],
    pub foci: Option<[[f64; 3]; 2]>,
}

/// MEASURED from `narwhal3d/commands.py::EllipseCmd`.
pub fn descriptor() -> Arc<Descriptor> {
    static ELLIPSE: OnceLock<Arc<Descriptor>> = OnceLock::new();
    ELLIPSE
        .get_or_init(|| {
            let toggle = |name: &str| OptionSpec {
                name: name.into(),
                kind: OptionKind::Toggle,
                default: Some(Value::Bool(false)),
            };
            let mode = |name: &str| OptionSpec {
                name: name.into(),
                kind: OptionKind::Mode,
                default: None,
            };
            Arc::new(Descriptor {
                name: "Ellipse".into(),
                steps: vec![
                    ("Ellipse center:".into(), StepKind::Point),
                    ("End of first axis:".into(), StepKind::Point),
                    ("End of second axis:".into(), StepKind::Point),
                ],
                variable_points: false,
                options: vec![
                    mode("Deformable"),
                    mode("Vertical"),
                    mode("Corner"),
                    mode("Diameter"),
                    mode("FromFoci"),
                    toggle("MarkFoci"),
                    mode("AroundCurve"),
                ],
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            })
        })
        .clone()
}

/// Number of point inputs required to finish the active mode.
pub fn step_count(mode: Mode) -> usize {
    match mode {
        Mode::Corner => 2,
        Mode::Default
        | Mode::Vertical
        | Mode::Diameter
        | Mode::DiameterVertical
        | Mode::FromFoci => 3,
    }
}

/// Base prompt override for the active mode and step index (None -> default descriptor prompt).
pub fn step_prompt(mode: Mode, step_index: usize) -> Option<&'static str> {
    match (mode, step_index) {
        (Mode::Corner, 0) => Some("First corner:"),
        (Mode::Corner, 1) => Some("Other corner:"),
        (Mode::Diameter | Mode::DiameterVertical, 0) => Some("Start of first axis:"),
        (Mode::Diameter | Mode::DiameterVertical, 1) => Some("End of first axis:"),
        (Mode::Diameter | Mode::DiameterVertical, 2) => Some("End of second axis:"),
        (Mode::FromFoci, 0) => Some("First focus:"),
        (Mode::FromFoci, 1) => Some("Second focus:"),
        (Mode::FromFoci, 2) => Some("Point on ellipse:"),
        _ => None,
    }
}

/// Mode selection policy (`EllipseCmd.on_mode`).
///
/// Returns `Err(Error::Unsupported)` when `AroundCurve` is requested before the
/// first point so the host compatibility path can take over cleanly without
/// mutating session state.
pub fn handle_mode(
    mode: Mode,
    option: &str,
    has_args: bool,
) -> Result<(Option<Mode>, Option<String>), Error> {
    match option {
        "Vertical" if !has_args && matches!(mode, Mode::Diameter | Mode::DiameterVertical) => Ok((
            Some(Mode::DiameterVertical),
            Some("Ellipse: Vertical -- the ellipse stands on the construction plane".into()),
        )),
        "Vertical" | "Corner" | "Diameter" | "FromFoci" | "AroundCurve" if has_args => Ok((
            None,
            Some(format!(
                "Ellipse: {option} is chosen before the first point"
            )),
        )),
        "AroundCurve" => Err(Error::Unsupported),
        "Corner" => Ok((
            Some(Mode::Corner),
            Some("Ellipse: Corner mode -- pick two opposite corners".into()),
        )),
        "Diameter" => Ok((Some(Mode::Diameter), None)),
        "FromFoci" => Ok((Some(Mode::FromFoci), None)),
        "Vertical" => Ok((
            Some(Mode::Vertical),
            Some("Ellipse: Vertical mode -- the ellipse stands on the construction plane".into()),
        )),
        _ => Ok((
            None,
            Some(format!(
                "Ellipse: the {option} option is not implemented yet"
            )),
        )),
    }
}

/// `a2`'s offset from the first axis, perpendicular to it (`EllipseCmd.second_axis_end`).
pub fn second_axis_end(center: [f64; 3], a1: [f64; 3], a2: [f64; 3]) -> [f64; 3] {
    let u = sub(a1, center);
    let w = sub(a2, center);
    let uu = dot(u, u);
    let k = if uu > EPS_DOT_SQ { dot(w, u) / uu } else { 0.0 };
    [
        center[0] + w[0] - k * u[0],
        center[1] + w[1] - k * u[1],
        center[2] + w[2] - k * u[2],
    ]
}

/// Computes the exact world-space ellipse axes (and optional focus points) from
/// the collected points and active CPlane.
pub fn build(
    mode: Mode,
    args: &[Arg],
    cplane: &CPlane,
    mark_foci: bool,
) -> Result<EllipseGeometry, String> {
    let pt = |i: usize| -> Result<[f64; 3], String> {
        match args.get(i) {
            Some(Arg::Point(p)) => Ok(*p),
            _ => Err("Ellipse: missing point input".into()),
        }
    };

    let (center, a1, raw_a2, foci) = match mode {
        Mode::Default => (pt(0)?, pt(1)?, pt(2)?, None),
        Mode::Corner => {
            let (c1, c2) = (pt(0)?, pt(1)?);
            let [u1, v1, w1] = cplane.from_world(c1);
            let [u2, v2, _w2] = cplane.from_world(c2);
            if !u1.is_finite()
                || !v1.is_finite()
                || !w1.is_finite()
                || !u2.is_finite()
                || !v2.is_finite()
            {
                return Err("Ellipse: the ellipse is not finite".into());
            }
            if (u2 - u1).abs() <= EPS_CORNER || (v2 - v1).abs() <= EPS_CORNER {
                return Err("Ellipse: the two corners must differ in both directions".into());
            }
            let cu = (u1 + u2) / 2.0;
            let cv = (v1 + v2) / 2.0;
            (
                cplane.to_world(cu, cv, w1),
                cplane.to_world(u1.max(u2), cv, w1),
                cplane.to_world(cu, v1.max(v2), w1),
                None,
            )
        }
        Mode::Diameter => {
            let (s0, s1, a2) = (pt(0)?, pt(1)?, pt(2)?);
            (mid(s0, s1), s1, a2, None)
        }
        Mode::Vertical | Mode::DiameterVertical => {
            let (center, p1, p2) = if mode == Mode::Vertical {
                (pt(0)?, pt(1)?, pt(2)?)
            } else {
                let (s0, s1) = (pt(0)?, pt(1)?);
                (mid(s0, s1), s1, pt(2)?)
            };
            let n = cplane.z;
            let d = sub(p1, center);
            let dn = dot(d, n);
            let proj = [d[0] - dn * n[0], d[1] - dn * n[1], d[2] - dn * n[2]];
            let Some(u) = normalize(proj) else {
                return Err(
                    "Ellipse: pick the first axis away from the centre along the construction plane"
                        .into(),
                );
            };
            let w = sub(p2, center);
            let wu = dot(w, u);
            let off = [w[0] - wu * u[0], w[1] - wu * u[1], w[2] - wu * u[2]];
            let a = text::dist(center, p1);
            let b = dot(off, off).sqrt();
            (
                center,
                [
                    center[0] + a * u[0],
                    center[1] + a * u[1],
                    center[2] + a * u[2],
                ],
                [
                    center[0] + b * n[0],
                    center[1] + b * n[1],
                    center[2] + b * n[2],
                ],
                None,
            )
        }
        Mode::FromFoci => {
            let (f1, f2, on) = (pt(0)?, pt(1)?, pt(2)?);
            let center = mid(f1, f2);
            let c = text::dist(f1, f2) / 2.0;
            let a = (text::dist(on, f1) + text::dist(on, f2)) / 2.0;
            let f12 = sub(f2, f1);
            let Some(u) = normalize(f12) else {
                return Err(
                    "Ellipse: the foci must differ and the point lie off the focal segment".into(),
                );
            };
            if !a.is_finite() || !c.is_finite() || a <= c {
                return Err(
                    "Ellipse: the foci must differ and the point lie off the focal segment".into(),
                );
            }
            let n = normalize(cross(f12, sub(on, f1))).unwrap_or(cplane.z);
            let v = cross(n, u);
            let b = (a * a - c * c).sqrt();
            let foci = mark_foci.then_some([f1, f2]);
            (
                center,
                [
                    center[0] + a * u[0],
                    center[1] + a * u[1],
                    center[2] + a * u[2],
                ],
                [
                    center[0] + b * v[0],
                    center[1] + b * v[1],
                    center[2] + b * v[2],
                ],
                foci,
            )
        }
    };

    let axis2 = second_axis_end(center, a1, raw_a2);
    // MarkFoci (reference help: "Places a point object at the focus locations") holds
    // for every flow, not only FromFoci (BH-0007): the foci lie on the MAJOR axis at
    // c = sqrt(a^2 - b^2) either side of the centre (a circle's coincide there).
    let foci = match foci {
        Some(f) => Some(f),
        None if mark_foci => {
            let (la, lb) = (text::dist(center, a1), text::dist(center, axis2));
            let (major_end, a, b) = if la >= lb {
                (a1, la, lb)
            } else {
                (axis2, lb, la)
            };
            let c = (a * a - b * b).max(0.0).sqrt();
            normalize(sub(major_end, center)).map(|u| {
                [
                    [
                        center[0] - c * u[0],
                        center[1] - c * u[1],
                        center[2] - c * u[2],
                    ],
                    [
                        center[0] + c * u[0],
                        center[1] + c * u[1],
                        center[2] + c * u[2],
                    ],
                ]
            })
        }
        None => None,
    };
    let all_finite = |p: &[f64; 3]| p.iter().all(|v| v.is_finite());
    if !all_finite(&center)
        || !all_finite(&a1)
        || !all_finite(&axis2)
        || foci.is_some_and(|[f1, f2]| !all_finite(&f1) || !all_finite(&f2))
    {
        return Err("Ellipse: the ellipse is not finite".into());
    }
    let la = text::dist(center, a1);
    let lb = text::dist(center, axis2);
    if !la.is_finite() || !lb.is_finite() {
        return Err("Ellipse: the ellipse is not finite".into());
    }
    if la < EPS_AXIS || lb < EPS_AXIS {
        return Err("Ellipse: both axes must have non-zero length".into());
    }
    Ok(EllipseGeometry {
        center,
        axis1: a1,
        axis2,
        foci,
    })
}

/// `n` + 1 points around `g` (closed: the last repeats the first), for display only.
pub fn sample(g: &EllipseGeometry, n: usize) -> Vec<[f64; 3]> {
    let (c, u, v) = (g.center, sub(g.axis1, g.center), sub(g.axis2, g.center));
    (0..=n)
        .map(|i| {
            let t = if i == n {
                0.0
            } else {
                std::f64::consts::TAU * i as f64 / n as f64
            };
            let (sn, cs) = (t.dsin(), t.dcos());
            [
                c[0] + cs * u[0] + sn * v[0],
                c[1] + cs * u[1] + sn * v[1],
                c[2] + cs * u[2] + sn * v[2],
            ]
        })
        .collect()
}

fn mid(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        (a[0] + b[0]) / 2.0,
        (a[1] + b[1]) / 2.0,
        (a[2] + b[2]) / 2.0,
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
    let length = dot(v, v).sqrt();
    if !length.is_finite() || length < EPS_AXIS {
        return None;
    }
    Some([v[0] / length, v[1] / length, v[2] / length])
}
