//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Curve-creation commands for the native host: `Curve`, `CurveThroughPt`,
//! `CurveThroughPolyline` and `ExtractWireframe`. MEASURED (steps, prompts, options,
//! defaults and messages) from the Python twins in `narwhal3d/commands.py`: `CurveCmd`,
//! `CurveThroughPtCmd`, `CurveThroughPolylineCmd` and `ExtractWireframeCmd`.
//!
//! The session only collects the inputs; the host builds each result as an exact NURBS
//! curve (rhino3dm `CreateControlPointCurve` layout, `bridge._make_periodic_curve`, or
//! pure_core's exact interpolation) and publishes it in one Undo record. CurveThrough-
//! Polyline's `SubCrv` option (MEASURED in VM 2026-12-18) enters a temporary sub-curve
//! picker; the source curve is never modified.

use crate::engine::{CommandId, EffectKind, Error, Input, Payload};
use crate::protocol::{
    strip, Arg, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol, Step,
    StepKind, Value,
};
use crate::text;
use std::sync::{Arc, OnceLock};

/// Every command this module runs.
pub const COMMANDS: [CommandId; 7] = [
    CommandId::Curve,
    CommandId::CurveThroughPt,
    CommandId::CurveThroughPolyline,
    CommandId::ExtractWireframe,
    CommandId::Catenary,
    CommandId::Conic,
    CommandId::CurveThroughSrfControlPt,
];

pub fn owns(c: CommandId) -> bool {
    COMMANDS.contains(&c)
}

pub fn effect_kind(c: CommandId) -> EffectKind {
    match c {
        CommandId::Curve => EffectKind::CreateControlCurve,
        CommandId::CurveThroughPt => EffectKind::CreateCurveThroughPt,
        CommandId::CurveThroughPolyline => EffectKind::CreateCurveThroughPolyline,
        CommandId::Catenary => EffectKind::CreateCatenary,
        CommandId::Conic => EffectKind::CreateConic,
        CommandId::CurveThroughSrfControlPt => EffectKind::CreateCurveThroughSrfControlPt,
        _ => EffectKind::ExtractWireframe,
    }
}

/// One build request.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveRequest {
    pub command: CommandId,
    /// Input objects in selection order.
    pub names: Vec<String>,
    /// `Curve`'s picked control points (unique points when `closed`).
    pub points: Vec<[f64; 3]>,
    /// The requested degree (`Curve`: 2 or 3).
    pub degree: i64,
    /// `CurveType=Interpolated`.
    pub interpolated: bool,
    /// `Knots`: 0 Uniform, 1 Chord, 2 SqrtChrd (pure_core interpolation styles).
    pub knots: u8,
    pub delete_input: bool,
    /// `OutputLayer=Input`.
    pub input_layer: bool,
    /// ExtractWireframe `GroupOutput=Yes`: the results form one new group.
    pub group_output: bool,
    /// `Curve`: build the periodic closed curve.
    pub closed: bool,
    /// Catenary `Mode` (ThroughPoint, Length, Parameter, Apex).
    pub mode: String,
    /// Catenary Length / Parameter, or Conic rho (NaN: Conic's curvature point).
    pub value: f64,
    /// Catenary `Output=Polyline` point count (0: Smooth).
    pub polyline_count: u32,
    /// Catenary `MarkApex`.
    pub mark_apex: bool,
    /// Conic `Tangent`/`Perpendicular` constraint name ("" when Conic runs unconstrained).
    pub conic_constraint: String,
    /// Conic constrained end: 0 = start (`conic_modes::END_START`), 1 = end (`END_END`).
    pub conic_constraint_end: u8,
    /// The active CPlane normal (its z axis) for the Conic constraint solve.
    pub plane_normal: [f64; 3],
    /// `CurveThroughPolyline` ran its SubCrv picker: `names` is the one source curve
    /// and `points` the raw start/end picks the host projects, trims and fits.
    pub subcrv: bool,
    /// Conic `SubCrv`: the raw start and end pick of the part of the curve `names[0]`
    /// that Tangent or Perpendicular follows, in place of any curve at the pick.
    pub conic_part: Option<[[f64; 3]; 2]>,
}

impl CurveRequest {
    pub fn kind(&self) -> EffectKind {
        effect_kind(self.command)
    }
}

fn option(name: &str, kind: OptionKind, default: Option<Value>) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind,
        default,
    }
}

fn mode(name: &str) -> OptionSpec {
    option(name, OptionKind::Mode, None)
}

fn choice(name: &str, choices: &[&str], default: &str) -> OptionSpec {
    option(
        name,
        OptionKind::Enum(choices.iter().map(|c| (*c).into()).collect()),
        Some(Value::Text(default.into())),
    )
}

fn degree() -> OptionSpec {
    option("Degree", OptionKind::NumberValue, Some(Value::Number(3.0)))
}

fn curve_type() -> OptionSpec {
    choice(
        "CurveType",
        &["ControlPoint", "Interpolated"],
        "ControlPoint",
    )
}

fn knots() -> OptionSpec {
    choice("Knots", &["Uniform", "Chord", "SqrtChrd"], "Chord")
}

fn build(name: &str, prompt: &str, options: Vec<OptionSpec>) -> Arc<Descriptor> {
    Arc::new(Descriptor {
        name: name.into(),
        steps: vec![(prompt.into(), StepKind::ObjectsMulti)],
        variable_points: false,
        options,
        preselect_names: 1,
        cancel_on_empty_set: true,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    })
}

pub fn descriptor(c: CommandId) -> Arc<Descriptor> {
    static ALL: OnceLock<Vec<Arc<Descriptor>>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        vec![
            // MEASURED `CurveCmd.options`.
            Arc::new(Descriptor {
                name: "Curve".into(),
                steps: Vec::new(),
                variable_points: true,
                // Documented: Degree, PersistentClose, AutoClose, Close, Sharp, Undo.
                options: vec![
                    degree(),
                    option(
                        "PersistentClose",
                        OptionKind::Toggle,
                        Some(Value::Bool(false)),
                    ),
                    option("AutoClose", OptionKind::Toggle, Some(Value::Bool(true))),
                    mode("Close"),
                    mode("Sharp"),
                    mode("Undo"),
                    // MEASURED (live): shown second; Yes is refused as not implemented.
                    option("SubDFriendly", OptionKind::Toggle, Some(Value::Bool(false))),
                ],
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }),
            build(
                "CurveThroughPt",
                "Select points:",
                vec![degree(), curve_type(), knots()],
            ),
            build(
                "CurveThroughPolyline",
                // MEASURED in VM (2026-12-18): the selection prompt is the longer
                // "Select polylines to build curves through:" (the docs' "Select
                // polylines." and the Python twin's "Select polylines:" are shorter).
                "Select polylines to build curves through:",
                vec![
                    degree(),
                    curve_type(),
                    knots(),
                    option("DeleteInput", OptionKind::Toggle, Some(Value::Bool(false))),
                    mode("SubCrv"),
                ],
            ),
            build(
                "ExtractWireframe",
                "Select surfaces or polysurfaces:",
                // MEASURED (reference help extractwireframe.htm): OutputLayer and
                // GroupOutput ("Groups the resulting objects"). OURS: GroupOutput
                // defaults to No (the help states no default).
                vec![
                    choice("OutputLayer", &["Current", "Input"], "Current"),
                    option("GroupOutput", OptionKind::Toggle, Some(Value::Bool(false))),
                ],
            ),
            // MEASURED `CatenaryCmd.steps` / `.options`.
            Arc::new(Descriptor {
                name: "Catenary".into(),
                steps: vec![
                    ("Start of catenary:".into(), StepKind::Point),
                    ("End of catenary:".into(), StepKind::Point),
                    (
                        "Catenary axis direction. Press Enter for default:".into(),
                        StepKind::Point,
                    ),
                    ("Point on catenary:".into(), StepKind::Point),
                ],
                variable_points: false,
                options: vec![
                    choice(
                        "Mode",
                        &["ThroughPoint", "Length", "Parameter", "Apex"],
                        "ThroughPoint",
                    ),
                    choice("Output", &["Smooth", "Polyline"], "Smooth"),
                    option(
                        "PointCount",
                        OptionKind::NumberValue,
                        Some(Value::Number(20.0)),
                    ),
                    option("MarkApex", OptionKind::Toggle, Some(Value::Bool(false))),
                ],
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }),
            // MEASURED `ConicCmd.steps` / `.options`.
            Arc::new(Descriptor {
                name: "Conic".into(),
                steps: conic_steps(false),
                variable_points: false,
                options: vec![
                    mode("Apex"),
                    mode("Tangent"),
                    mode("Perpendicular"),
                    mode("SubCrv"),
                ],
                preselect_names: 0,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }),
            // MEASURED `CurveThroughSrfControlPtCmd` (research_preview_14 P33).
            Arc::new(Descriptor {
                name: "CurveThroughSrfControlPt".into(),
                steps: vec![
                    ("Select surface:".into(), StepKind::Objects),
                    (
                        "Select point to draw curve through:".into(),
                        StepKind::Point,
                    ),
                ],
                variable_points: false,
                options: vec![
                    degree(),
                    choice(
                        "CurveType",
                        &["ControlPoint", "Interpolated"],
                        "Interpolated",
                    ),
                    choice("Direction", &["U", "V", "Both"], "U"),
                    mode("Toggle"),
                ],
                preselect_names: 1,
                cancel_on_empty_set: false,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: Vec::new(),
            }),
        ]
    });
    let i = COMMANDS.iter().position(|x| *x == c).unwrap_or(0);
    all[i].clone()
}

// ------------------------------------------------------------------------------ Curve

/// MEASURED `units.document_tolerance` default: the autoclose distance.
pub const DEFAULT_TOLERANCE: f64 = 0.01;

/// `Curve`'s variable-point state (`CurveCmd` + the base `Command` variable-point path).
#[derive(Clone, Debug, PartialEq)]
pub struct CurveState {
    pub tolerance: f64,
    /// The finish closes the curve (autoclose or `Close`): the last point repeats the start.
    pub closed: bool,
    /// Conic `Apex`: the apex is picked before the end.
    pub apex_first: bool,
    /// Conic `Tangent`/`Perpendicular`: the active constraint and the end it constrains
    /// (0 start, 1 end). Python `ConicCmd._constraint_mode` / `._constraint_end`.
    pub constraint: Option<(String, u8)>,
    /// CurveThroughPolyline's SubCrv picker was entered (`subcrv_enter`).
    pub subcrv: bool,
    /// Conic's SubCrv picker runs: the points placed before it.
    picking: Option<Vec<Arg>>,
    /// Conic's chosen part: the curve's name, then the start and end picks.
    part: Option<(String, [[f64; 3]; 2])>,
    /// `Curve`'s last accepted Degree (a refused value restores it).
    pub degree: f64,
}

impl Default for CurveState {
    fn default() -> Self {
        Self {
            tolerance: DEFAULT_TOLERANCE,
            closed: false,
            apex_first: false,
            constraint: None,
            subcrv: false,
            picking: None,
            part: None,
            degree: 3.0,
        }
    }
}

/// CurveThroughPolyline's SubCrv (MEASURED in VM 2026-12-18, session run_df0daf0b):
/// typing `subcrv` at "Select polylines to build curves through:" enters
/// "Select curve to temporarily shorten:", then a start and an end pick. The
/// documented example (subcrv.htm, ExtrudeCrv) asks "Start of curve" / "End of
/// curve"; the VM typed flow did NOT surface them (a pre-selected curve accepted by
/// Enter went straight to the settings prompt), so the start/end prompts follow the
/// documented mechanism -- the known doc/VM disagreement, recorded here. The source
/// curve is only shortened TEMPORARILY: the picker's result is host-side state, never
/// a document edit (DeleteInput stays the user's choice).
pub(crate) fn subcrv_enter(state: &mut CurveState, protocol: &mut Protocol) -> Step {
    state.subcrv = true;
    enter_picker(protocol, None);
    Step::stay(None)
}

/// The SubCrv picker's steps, and `after`, the step it returns to.
fn enter_picker(protocol: &mut Protocol, after: Option<(String, StepKind)>) {
    // The pre-selection is NOT carried into `args`: at the picker's Objects step an
    // empty Enter still accepts it (MEASURED in VM: the pre-selected curve is accepted
    // by Enter at "Select curve to temporarily shorten:").
    protocol.args.clear();
    protocol.step_index = 0;
    let mut steps = vec![
        (
            "Select curve to temporarily shorten:".into(),
            StepKind::Objects,
        ),
        ("Start of curve:".into(), StepKind::Point),
        ("End of curve:".into(), StepKind::Point),
    ];
    steps.extend(after);
    protocol.set_steps(steps);
}

fn points(protocol: &Protocol) -> Vec<[f64; 3]> {
    protocol
        .args
        .iter()
        .filter_map(|a| match a {
            Arg::Point(p) => Some(*p),
            _ => None,
        })
        .collect()
}

/// MEASURED `_curve_point_prompt` + `_close_gated_prompt`: Close only from three points.
pub fn curve_prompt(protocol: &Protocol) -> String {
    let n = protocol.args.len();
    let base = match n {
        0 => "Start of curve:",
        1 => "Next point:",
        _ => "Next point. Press Enter when done:",
    };
    // MEASURED (live): SubDFriendly after Degree; Undo from the second prompt.
    let shown: &[usize] = match n {
        0 => &[0, 6, 1, 2],
        1 | 2 => &[0, 6, 1, 2, 5],
        _ => &[0, 6, 1, 2, 3, 4, 5],
    };
    protocol.prompt_with_base_and_options(Some(base), Some(shown))
}

/// The highest degree `Curve` builds (documented NURBS limit).
pub const CURVE_MAX_DEGREE: f64 = 11.0;

fn curve_flag(protocol: &Protocol, name: &str) -> bool {
    matches!(protocol.option_value(name), Some(Value::Bool(true)))
}

/// Conic's options at the current step: SubCrv only where it can be used (OURS), at the
/// pick on the curve, and nothing while its picker runs.
pub fn conic_prompt(state: &CurveState, protocol: &Protocol) -> String {
    let shown: &[usize] = match state.at_curve_pick(protocol) {
        _ if state.picking.is_some() => &[],
        true => &[0, 1, 2, 3],
        false => &[0, 1, 2],
    };
    protocol.prompt_with_base_and_options(None, Some(shown))
}

/// MEASURED `ConicCmd.RHO_PROMPT`.
pub const RHO_PROMPT: &str = "Curvature point or rho <0.500>:";

fn conic_steps(apex_first: bool) -> Vec<(String, StepKind)> {
    let mut v: Vec<(String, StepKind)> = [
        "Start of conic:",
        if apex_first { "Apex:" } else { "End of conic:" },
        if apex_first { "End of conic:" } else { "Apex:" },
        RHO_PROMPT,
    ]
    .iter()
    .map(|p| ((*p).to_string(), StepKind::Point))
    .collect();
    v.truncate(4);
    v
}

/// MEASURED `ConicCmd.on_mode` (Tangent/Perpendicular): the relabeled steps while a
/// curve constraint is active. OURS (the Python twin's flow, tagged OURS there): the
/// constraint curve is the nearest document curve at the constrained pick -- there is
/// no separate "Select curve:" step. The reference application's measured prompt DOES show
/// `Select curve:` after the Tangent/Perpendicular token; the narwhal3d twin this
/// native port mirrors never had it, so the twin governs here.
fn conic_constraint_steps(name: &str, start: bool) -> Vec<(String, StepKind)> {
    let start_prompt = if start {
        format!("Start of conic ({name} to curve):")
    } else {
        "Start of conic:".to_string()
    };
    let end_prompt = if start {
        "End of conic:".to_string()
    } else {
        format!("End of conic ({name} to curve):")
    };
    vec![
        (start_prompt, StepKind::Point),
        (end_prompt, StepKind::Point),
        ("Apex:".to_string(), StepKind::Point),
        (RHO_PROMPT.to_string(), StepKind::Point),
    ]
}

/// MEASURED `CatenaryCmd._MODE_FINAL_STEP`.
fn catenary_final_step(mode: &str) -> (String, StepKind) {
    let (p, k) = match mode {
        "Length" => ("Length of catenary:", StepKind::Number),
        "Parameter" => ("Catenary parameter:", StepKind::Number),
        "Apex" => ("Apex point of catenary:", StepKind::Point),
        _ => ("Point on catenary:", StepKind::Point),
    };
    (p.into(), k)
}

impl CurveState {
    /// Conic: the next point is the one on the curve of Tangent or Perpendicular.
    fn at_curve_pick(&self, protocol: &Protocol) -> bool {
        let end = self.constraint.as_ref().map(|(_, end)| usize::from(*end));
        self.picking.is_none() && end == Some(protocol.args.len())
    }

    /// Catenary / Conic: fixed steps with the Python `_enter_default`s and mode switches.
    pub fn feed_fixed(
        &mut self,
        c: CommandId,
        protocol: &mut Protocol,
        input: Input,
        ctx: &Context,
    ) -> Result<Step, Error> {
        let step = self.feed_steps(c, protocol, input, ctx)?;
        Ok(self.picked(protocol).unwrap_or(step))
    }

    /// Conic's SubCrv picker after an answer: a bad one is asked for again, and after the
    /// last one the command goes on where it was.
    fn picked(&mut self, protocol: &mut Protocol) -> Option<Step> {
        self.picking.as_ref()?;
        let names = names_at(protocol, 0);
        let picks = points(protocol);
        if !protocol.args.is_empty() && names.len() != 1 {
            protocol.args.clear();
            protocol.step_index = 0;
            return Some(Step::stay(Some(
                "Conic: select one curve for SubCrv".into(),
            )));
        }
        let [start, end] = picks[..] else {
            return None;
        };
        if start == end {
            protocol.args.pop();
            protocol.step_index -= 1;
            let same = "Conic: the part starts and ends at the same point; pick another end";
            return Some(Step::stay(Some(same.into())));
        }
        self.part = Some((names[0].clone(), [start, end]));
        protocol.args = self.picking.take().unwrap_or_default();
        protocol.step_index = protocol.args.len();
        let (name, end) = self.constraint.as_ref()?;
        protocol.set_steps(conic_constraint_steps(name, *end == 0));
        let which = if *end == 0 { "start" } else { "end" };
        let next = format!("Conic: pick {which} on that part of the curve ({name})");
        Some(Step::stay(Some(next)))
    }

    fn feed_steps(
        &mut self,
        c: CommandId,
        protocol: &mut Protocol,
        input: Input,
        ctx: &Context,
    ) -> Result<Step, Error> {
        let n = protocol.args.len();
        let typed = match input {
            Input::Cancel => {
                return Ok(Step::finish(Some(format!(
                    "{} cancelled",
                    protocol.descriptor().name
                ))))
            }
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Point(p) => {
                let step = protocol.feed_point(p).ok_or(Error::Unsupported)?;
                return Ok(step);
            }
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => strip(t),
        };
        let pending = protocol.has_pending_option();
        if !pending && c == CommandId::Catenary && n == 2 && typed.is_empty() {
            // DERIVED P30 `_enter_default`: the default axis point.
            let pts = points(protocol);
            let axis = crate::catenary_command_v1::default_axis_point(&ctx.cplane, pts[0], pts[1]);
            return match axis {
                Some(a) => protocol.feed_point(a).ok_or(Error::Unsupported),
                None => Ok(Step::stay(None)),
            };
        }
        if !pending && c == CommandId::Conic && n == 3 {
            // MEASURED `ConicCmd._parse` / `_enter_default`: a number is rho, Enter 0.5.
            let rho = if typed.is_empty() {
                Some(0.5)
            } else {
                typed.parse::<f64>().ok()
            };
            if let Some(r) = rho {
                return Ok(protocol.advance_arg(Arg::Number(r)));
            }
        }
        let (step, event) = protocol.feed_text_with_option_event(typed, ctx);
        if let Some(OptionEvent::Mode(name)) = event {
            return Ok(self.conic_mode(protocol, &name));
        }
        if c == CommandId::Catenary && protocol.args.len() <= 3 {
            let mode = text_opt(protocol, "Mode", "ThroughPoint");
            protocol.replace_steps_from(3, vec![catenary_final_step(&mode)]);
        }
        Ok(step)
    }

    /// MEASURED `ConicCmd.on_mode`.
    fn conic_mode(&mut self, protocol: &mut Protocol, name: &str) -> Step {
        let msg = match name {
            "Apex" if self.constraint.is_some() => {
                let (active, _) = self.constraint.as_ref().expect("checked above");
                format!("Conic: Apex pick order cannot be combined with {active}")
            }
            "Apex" if protocol.args.len() > 1 => {
                "Conic: Apex must be chosen before the end point".to_string()
            }
            "Apex" => {
                self.apex_first = true;
                protocol.set_steps(conic_steps(true));
                "Conic: pick start, apex, then end".to_string()
            }
            // MEASURED `CurveThroughSrfControlPtCmd.on_mode`.
            "Toggle" if protocol.descriptor().name == "CurveThroughSrfControlPt" => {
                let d = if text_opt(protocol, "Direction", "U") == "U" {
                    "V"
                } else {
                    "U"
                };
                protocol.set_option_value("Direction", Value::Text(d.into()));
                format!("CurveThroughSrfControlPt: Direction={d}")
            }
            "Tangent" | "Perpendicular" if self.apex_first => {
                format!("Conic: {name} cannot be combined with Apex mode")
            }
            "Tangent" | "Perpendicular" if self.constraint.is_some() => {
                let (active, _) = self.constraint.as_ref().expect("checked above");
                format!("Conic: {active} is already active")
            }
            "Tangent" | "Perpendicular" if protocol.args.len() >= 2 => {
                format!("Conic: {name} must be chosen before the end point is placed")
            }
            "Tangent" | "Perpendicular" => {
                // MATCH Python `ConicCmd.on_mode` (the OURS point-based flow): the
                // constraint applies to the start (no point yet) or the end (exactly
                // one point); the constraint curve is the nearest document curve at
                // the constrained pick, resolved by the host at Execute. See
                // `conic_constraint_steps` for the doc/VM disagreement this follows.
                let start = protocol.args.is_empty();
                self.constraint = Some((name.to_string(), u8::from(!start)));
                protocol.set_steps(conic_constraint_steps(name, start));
                if start {
                    format!(
                        "Conic: pick start on curve ({name}), end, apex, then curvature point or rho"
                    )
                } else {
                    format!("Conic: pick end on curve ({name}), apex, then curvature point or rho")
                }
            }
            // The shared part-of-a-curve picker (#38). OURS: it shortens the curve that
            // Tangent or Perpendicular follows, the only curve Conic takes.
            "SubCrv" if self.picking.is_some() || self.at_curve_pick(protocol) => {
                let before = self.picking.take();
                self.picking = Some(before.unwrap_or_else(|| protocol.args.clone()));
                let after = protocol.steps().last().cloned();
                enter_picker(protocol, after);
                return Step::stay(None);
            }
            "SubCrv" if self.constraint.is_some() => {
                "Conic: SubCrv must be chosen before the point on the curve is placed".to_string()
            }
            "SubCrv" => {
                "Conic: SubCrv takes a part of the curve for Tangent or Perpendicular; choose one \
                 of these first"
                    .to_string()
            }
            other => format!("Conic: {other} is not implemented yet"),
        };
        Step::stay(Some(msg))
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input,
        ctx: &Context,
    ) -> Result<Step, Error> {
        let before = protocol.args.len();
        let (step, event) = match input {
            Input::Cancel => return Ok(Step::finish(Some("Curve cancelled".into()))),
            Input::CurvePoint(..) => return Err(Error::Malformed),
            Input::Point(p) => (protocol.feed_point(p).ok_or(Error::Unsupported)?, None),
            Input::Enter => protocol.feed_text_with_option_event("", ctx),
            Input::Text(t) | Input::TextWithCursor(t, _) => {
                protocol.feed_text_with_option_event(strip(t), ctx)
            }
        };
        match event {
            Some(OptionEvent::Mode(name)) => return Ok(self.on_mode(protocol, &name)),
            Some(OptionEvent::Set(name, Value::Bool(true))) if name == "SubDFriendly" => {
                protocol.set_option_value("SubDFriendly", Value::Bool(false));
                return Ok(Step::stay(Some(
                    "Curve: SubDFriendly=Yes is not implemented yet".into(),
                )));
            }
            Some(OptionEvent::Set(name, Value::Number(v))) if name == "Degree" => {
                if !(v.fract() == 0.0 && (1.0..=CURVE_MAX_DEGREE).contains(&v)) {
                    protocol.set_option_value("Degree", Value::Number(self.degree));
                    return Ok(Step::stay(Some(
                        "Curve: Degree must be a whole number from 1 to 11".into(),
                    )));
                }
                self.degree = v;
                return Ok(step);
            }
            _ => {}
        }
        if step.next == Next::Execute {
            if curve_flag(protocol, "PersistentClose") && points(protocol).len() >= 3 {
                // Documented: the curve stays closed (smoothly) while points are added.
                let first = points(protocol)[0];
                protocol.args.push(Arg::Point(first));
                self.closed = true;
            }
            return Ok(finish(protocol));
        }
        if step.next == Next::Continue && protocol.args.len() == before + 1 {
            // Base `Command.on_point` with `autoclose = True` (the AutoClose toggle).
            let pts = points(protocol);
            if curve_flag(protocol, "AutoClose")
                && pts.len() >= 4
                && text::dist(pts[0], pts[pts.len() - 1]) <= self.tolerance
            {
                self.closed = true;
                return Ok(finish(protocol));
            }
        }
        Ok(step)
    }

    /// MEASURED `CurveCmd.on_mode`.
    fn on_mode(&mut self, protocol: &mut Protocol, name: &str) -> Step {
        match name {
            "Undo" => {
                if protocol.args.is_empty() {
                    return Step::stay(Some("Curve: there is no point to undo".into()));
                }
                protocol.args.pop();
                Step::stay(Some(format!(
                    "Curve: removed the last point ({} left)",
                    protocol.args.len()
                )))
            }
            "Close" => {
                if protocol.args.len() < 3 {
                    return Step::stay(Some("Curve: Close needs at least three points".into()));
                }
                let first = points(protocol)[0];
                protocol.args.push(Arg::Point(first));
                self.closed = true;
                finish(protocol)
            }
            "Sharp" => {
                // Documented: closes with a kink -- a NON-periodic curve whose last
                // control point is the start.
                if protocol.args.len() < 3 {
                    return Step::stay(Some("Curve: Sharp needs at least three points".into()));
                }
                let first = points(protocol)[0];
                protocol.args.push(Arg::Point(first));
                self.closed = false;
                finish(protocol)
            }
            other => Step::stay(Some(format!(
                "Curve: the {other} option is not implemented yet"
            ))),
        }
    }
}

fn finish(protocol: &Protocol) -> Step {
    if protocol.args.len() < 2 {
        return Step::finish(Some("Need at least 2 points".into()));
    }
    Step::execute()
}

// ---------------------------------------------------------------------------- payloads

fn names_at(protocol: &Protocol, i: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let raw = match protocol.args.get(i) {
        Some(Arg::Names(n)) => n.clone(),
        Some(Arg::Text(n)) => vec![n.clone()],
        _ => Vec::new(),
    };
    for n in raw {
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

fn text_opt(protocol: &Protocol, name: &str, default: &str) -> String {
    match protocol.option_value(name) {
        Some(Value::Text(t)) => t.clone(),
        _ => default.into(),
    }
}

/// The effect for a completed session, or the refusal (MEASURED messages).
/// `cplane_z` is the active CPlane normal (Python `_active_cplane(ctx).zaxis`); the
/// Conic `Tangent`/`Perpendicular` solve needs it for the perpendicular direction.
pub fn payload(
    c: CommandId,
    state: &CurveState,
    protocol: &Protocol,
    cplane_z: [f64; 3],
) -> Result<Payload, String> {
    let name = descriptor(c).name.clone();
    let mut r = CurveRequest {
        command: c,
        names: Vec::new(),
        points: Vec::new(),
        degree: 3,
        interpolated: text_opt(protocol, "CurveType", "ControlPoint") == "Interpolated",
        knots: match text_opt(protocol, "Knots", "Chord").as_str() {
            "Uniform" => 0,
            "SqrtChrd" => 2,
            _ => 1,
        },
        delete_input: matches!(
            protocol.option_value("DeleteInput"),
            Some(Value::Bool(true))
        ),
        input_layer: text_opt(protocol, "OutputLayer", "Current") == "Input",
        group_output: matches!(
            protocol.option_value("GroupOutput"),
            Some(Value::Bool(true))
        ),
        closed: false,
        mode: text_opt(protocol, "Mode", "ThroughPoint"),
        value: f64::NAN,
        polyline_count: 0,
        mark_apex: matches!(protocol.option_value("MarkApex"), Some(Value::Bool(true))),
        conic_constraint: state
            .constraint
            .as_ref()
            .map(|(name, _)| name.clone())
            .unwrap_or_default(),
        conic_constraint_end: state.constraint.as_ref().map_or(0, |(_, end)| *end),
        plane_normal: cplane_z,
        subcrv: false,
        conic_part: None,
    };
    if c == CommandId::CurveThroughSrfControlPt {
        // MEASURED `CurveThroughSrfControlPtCmd.execute`.
        r.names = names_at(protocol, 0);
        r.points = points(protocol);
        r.mode = text_opt(protocol, "Direction", "U");
        r.interpolated = text_opt(protocol, "CurveType", "Interpolated") == "Interpolated";
        let d = match protocol.option_value("Degree") {
            Some(Value::Number(v)) => *v,
            _ => 3.0,
        };
        if !(d.is_finite() && d.fract() == 0.0 && d >= 1.0) {
            return Err("CurveThroughSrfControlPt: Degree must be a whole number >= 1".into());
        }
        r.degree = d.min(1e9) as i64;
        if r.names.is_empty() || r.points.is_empty() {
            return Err("CurveThroughSrfControlPt: select a surface".into());
        }
        return Ok(Payload::Curves(Box::new(r)));
    }
    if matches!(c, CommandId::Catenary | CommandId::Conic) {
        r.points = points(protocol);
        if let Some(v) = protocol.args.iter().find_map(|a| match a {
            Arg::Number(v) => Some(*v),
            _ => None,
        }) {
            r.value = v;
        }
        if let (CommandId::Conic, Some((name, part))) = (c, &state.part) {
            r.names = vec![name.clone()];
            r.conic_part = Some(*part);
        }
        if c == CommandId::Conic && state.apex_first && r.points.len() >= 3 {
            // Start, apex, end -> start, end, apex.
            r.points.swap(1, 2);
        }
        if c == CommandId::Catenary && text_opt(protocol, "Output", "Smooth") == "Polyline" {
            // MEASURED `CatenaryCmd.execute`.
            let v = match protocol.option_value("PointCount") {
                Some(Value::Number(v)) => *v,
                _ => 20.0,
            };
            if !(v.fract() == 0.0 && (2.0..=1e6).contains(&v)) {
                return Err("Catenary: PointCount must be a whole number >= 2".into());
            }
            r.polyline_count = v as u32;
        }
        return Ok(Payload::Curves(Box::new(r)));
    }
    if c == CommandId::Curve {
        let mut pts = points(protocol);
        r.degree = match protocol.option_value("Degree") {
            Some(Value::Number(v)) if v.fract() == 0.0 && (1.0..=CURVE_MAX_DEGREE).contains(v) => {
                *v as i64
            }
            _ => return Err("Curve: Degree must be a whole number from 1 to 11".into()),
        };
        if state.closed {
            // MEASURED `CurveCmd.execute`: the periodic curve from the UNIQUE points.
            pts.pop();
            r.closed = true;
        }
        r.points = pts;
        return Ok(Payload::Curves(Box::new(r)));
    }
    r.names = names_at(protocol, 0);
    if c == CommandId::CurveThroughPolyline && state.subcrv {
        // MEASURED in VM: the SubCrv picker leaves the source curve's name in `names`
        // and its two raw picks (start, end) here; the host projects them onto the
        // curve, cuts the exact sub-curve and fits through the shortened span.
        r.points = points(protocol);
        r.subcrv = true;
    }
    if c != CommandId::ExtractWireframe {
        // MEASURED `CurveThroughPolylineCmd.execute` / `CurveThroughPtCmd.execute`.
        let d = match protocol.option_value("Degree") {
            Some(Value::Number(v)) => *v,
            _ => 3.0,
        };
        if !(d.is_finite() && d.fract() == 0.0 && d >= 1.0) {
            return Err(format!(
                "{name}: Degree must be a whole number greater than zero"
            ));
        }
        r.degree = d.min(1e9) as i64;
    }
    if r.names.is_empty() {
        return Err(match c {
            CommandId::ExtractWireframe => "ExtractWireframe: select surfaces or polysurfaces",
            CommandId::CurveThroughPolyline => "CurveThroughPolyline: select polylines",
            _ => "CurveThroughPt: at least two distinct point objects are required",
        }
        .into());
    }
    Ok(Payload::Curves(Box::new(r)))
}

/// The APPLIED message: the host APPLIES the detail text.
pub fn applied_message(r: &CurveRequest, text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    Some(match r.command {
        // The host applies the whole line (counts and sources are host facts).
        CommandId::CurveThroughPt
        | CommandId::ExtractWireframe
        | CommandId::CurveThroughPolyline
        | CommandId::Catenary
        | CommandId::Conic
        | CommandId::CurveThroughSrfControlPt => text.to_string(),
        _ => format!("Created {text}"),
    })
}
