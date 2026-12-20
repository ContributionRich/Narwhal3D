//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Fillet` and `Chamfer` between two curves. MEASURED from `commands.py` `FilletCmd` /
//! `ChamferCmd` (the compatibility path) and `fillet.fillet_curves` / `chamfer_curves`.
//!
//! Two object steps choose the curves (a typed name, or a click that also gives the pick
//! point). The host then feeds each curve's exact NURBS form (`nc_session_feed_curve`); a
//! joined curve's segments come first, one record each, flagged
//! `CURVE_SEGMENT_START | CURVE_SEGMENT_END`. Rust owns everything after that: which segment a
//! pick means, the corner solvers (`narwhal_pure_core::curve_fillet`), trimming each input at
//! its tangent point (`nurbs_trim::trimmed`, openNURBS `Trim`), extending it (an arc along its
//! circle, a tangent line or a smooth cubic) and joining (orienting the pieces into one chain).
//! The effect hands the host exact output curves: group 0 replaces the first curve, group 1
//! the second and group 2 is the new fillet arc or chamfer line. Every output is exact NURBS
//! (an arc is a rational degree-2 arc, a line a line), never a polyline approximation.

use crate::curve_input::{CurveData, CURVE_KIND_ARC, CURVE_SEGMENT_END, CURVE_SEGMENT_START};
use crate::curve_output::{OutputCurve, JOIN_JOINED, KIND_ARC, KIND_LINE, KIND_NURBS};
use crate::curve_output::{JOIN_NEW, KIND_POLYLINE};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    Arg, Context, Descriptor, Next, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind,
    Value,
};
use crate::split::{detect_overlap, view, HIT_DEPTH};
use crate::text::format_num;
use narwhal_pure_core::curve_fillet as cf;
use narwhal_pure_core::curve_fillet::{ExtKind, Plane3, Primitive3, SmoothExtension};
use narwhal_pure_core::curvex::{arc_nurbs, curve_curve_hits};
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::nearest::{search, Nurbs};
use narwhal_pure_core::nurbs_trim::{reversed, trimmed};
use narwhal_pure_core::printwidths::py_repr_float;
use std::sync::{Arc, OnceLock};

type P3 = [f64; 3];

/// `NcDivideState.role`: an object step.
pub const ROLE_SELECT: u32 = 0;
/// Feed `names[curve_count]` with `nc_session_feed_curve` (its segments first).
pub const ROLE_CURVES: u32 = 2;
/// A number step (Chamfer's distances) or a value sub-prompt: typed text only.
pub const ROLE_VALUE: u32 = 1;

/// Effect row 0 `[action_a, action_b, flags]`: what happens to each named curve.
pub const KEEP: u32 = 0;
/// Replace the named curve with its group's curves (joined when more than one).
pub const REPLACE: u32 = 1;
/// Delete the named curve.
pub const DELETE: u32 = 2;
/// Row 0 flag: group 2 is a new object (the arc or the chamfer line).
pub const ADD_CORNER: u32 = 1;
/// The fed record is one segment of the next whole curve.
pub const SEGMENT: u32 = CURVE_SEGMENT_START | CURVE_SEGMENT_END;

/// MEASURED `FilletCmd.UNABLE`.
const UNABLE: &str = "Unable to fillet the curves. The fillet radius may be too big or the \
curves may not be on the same plane near the fillet.";
const TAU: f64 = std::f64::consts::TAU;
/// `fillet_curves`' default tolerance and the chamfer's intersection tolerance.
const FILLET_TOL: f64 = 1e-7;
const CHAMFER_TOL: f64 = 1e-6;

fn option(name: &str, kind: OptionKind, default: Option<Value>) -> OptionSpec {
    OptionSpec {
        name: name.into(),
        kind,
        default,
    }
}

fn choices(names: &[&str]) -> OptionKind {
    OptionKind::Enum(names.iter().map(|s| (*s).to_owned()).collect())
}

fn shared_options() -> Vec<OptionSpec> {
    vec![
        option("Join", OptionKind::Toggle, Some(Value::Bool(false))),
        option("Trim", OptionKind::Toggle, Some(Value::Bool(true))),
        option(
            "ExtendArcsBy",
            choices(&["Arc", "Line"]),
            Some(Value::Text("Arc".into())),
        ),
        option(
            "ExtendOtherCurvesBy",
            choices(&["Line", "Smooth"]),
            Some(Value::Text("Line".into())),
        ),
    ]
}

fn build(name: &str, verb: &str, options: Vec<OptionSpec>) -> Arc<Descriptor> {
    Arc::new(Descriptor {
        name: name.into(),
        steps: vec![
            (format!("Select first curve to {verb}:"), StepKind::Objects),
            (format!("Select second curve to {verb}:"), StepKind::Objects),
        ],
        variable_points: false,
        options,
        preselect_names: 0,
        cancel_on_empty_set: false,
        silent_empty_cancel: false,
        mode_switches: Vec::new(),
        step_options: Vec::new(),
    })
}

/// MEASURED `FilletCmd` (research_preview_14 R5 Fillet).
pub fn fillet_descriptor() -> Arc<Descriptor> {
    static D: OnceLock<Arc<Descriptor>> = OnceLock::new();
    D.get_or_init(|| {
        let mut options = vec![option(
            "Radius",
            OptionKind::NumberValue,
            Some(Value::Number(1.0)),
        )];
        options.extend(shared_options());
        options.push(option(
            "Dynamic",
            OptionKind::Toggle,
            Some(Value::Bool(false)),
        ));
        build("Fillet", "fillet", options)
    })
    .clone()
}

/// MEASURED `ChamferCmd` (research_preview_14 R5 Chamfer).
pub fn chamfer_descriptor() -> Arc<Descriptor> {
    static D: OnceLock<Arc<Descriptor>> = OnceLock::new();
    D.get_or_init(|| {
        let mut options = vec![option("Distances", OptionKind::Mode, None)];
        options.extend(shared_options());
        build("Chamfer", "chamfer", options)
    })
    .clone()
}

/// One chosen curve's exact data and, for a joined curve, its segments in order.
#[derive(Clone, Debug, PartialEq)]
struct Fed {
    whole: CurveData,
    segs: Vec<CurveData>,
}

/// One fillet's or chamfer's document change.
#[derive(Clone, Debug, PartialEq)]
pub struct CornerRequest {
    /// The first and second curve (one name when both picks are on one joined curve).
    pub names: Vec<String>,
    /// What happens to each name (`KEEP`, `REPLACE`, `DELETE`).
    pub actions: [u32; 2],
    pub flags: u32,
    /// Group 0/1 replace `names[0]`/`names[1]`; group 2 is the new corner curve.
    pub curves: Vec<OutputCurve>,
    /// The message before ` -> <name>` and the text after it.
    pub head: String,
    pub tail: String,
}

impl CornerRequest {
    pub fn rows(&self) -> Vec<[f64; 3]> {
        vec![[
            f64::from(self.actions[0]),
            f64::from(self.actions[1]),
            f64::from(self.flags),
        ]]
    }
}

/// APPLIED text = the display name the message shows (the new corner curve, or the joined
/// replacement).
pub fn applied_message(request: &CornerRequest, text: &str) -> Option<String> {
    (!text.is_empty() && !text.contains('\n'))
        .then(|| format!("{} -> {text}{}", request.head, request.tail))
}

#[derive(Clone, Debug, PartialEq)]
struct PlannedCorner {
    request: CornerRequest,
    arc: OutputCurve,
    trim_curves: Vec<OutputCurve>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CornerState {
    chamfer: bool,
    /// The pick point of each object step (a typed name has none).
    picks: [Option<P3>; 2],
    /// Both curves are chosen: their data is asked for.
    chosen: Option<[String; 2]>,
    fed: Vec<Fed>,
    segs: Vec<CurveData>,
    planned: Option<CornerRequest>,
    /// Join coincidence (the document's absolute tolerance).
    tol: f64,
    /// First picked point for two-point dynamic radius (`Dynamic=Yes`).
    radius_base: Option<P3>,
    /// True once the `Dynamic=Yes` radius step has been accepted or cancelled out of.
    radius_confirmed: bool,
}

impl Default for CornerState {
    fn default() -> Self {
        Self::new(false)
    }
}

/// The two chamfer distances, kept (sticky) as the Distances option's value `"a,b"`.
fn distances(protocol: &Protocol) -> [f64; 2] {
    match protocol.option_value("Distances") {
        Some(Value::Text(t)) => {
            let mut it = t.split(',').filter_map(|s| s.parse::<f64>().ok());
            match (it.next(), it.next()) {
                (Some(a), Some(b)) => [a, b],
                _ => [1.0, 1.0],
            }
        }
        _ => [1.0, 1.0],
    }
}

fn set_distances(protocol: &mut Protocol, d: [f64; 2]) {
    protocol.set_option_value("Distances", Value::Text(format!("{},{}", d[0], d[1])));
}

const FIRST: &str = "First chamfer distance";
const SECOND: &str = "Second chamfer distance";

impl CornerState {
    pub fn new(chamfer: bool) -> Self {
        Self {
            chamfer,
            picks: [None, None],
            chosen: None,
            fed: Vec::new(),
            segs: Vec::new(),
            planned: None,
            tol: 0.001,
            radius_base: None,
            radius_confirmed: false,
        }
    }

    fn dynamic_enabled(&self, protocol: &Protocol) -> bool {
        !self.chamfer && matches!(protocol.option_value("Dynamic"), Some(Value::Bool(true)))
    }

    fn current_radius(protocol: &Protocol) -> f64 {
        match protocol.option_value("Radius") {
            Some(Value::Number(r)) => *r,
            _ => 1.0,
        }
    }

    fn radius_prompt(&self, protocol: &Protocol) -> String {
        if self.radius_base.is_some() {
            "Second point for radius:".into()
        } else {
            format!(
                "Specify fillet radius, or pick two points <{:.3}>:",
                Self::current_radius(protocol)
            )
        }
    }

    fn sync_dynamic_step(&self, protocol: &mut Protocol) {
        if self.dynamic_enabled(protocol) {
            protocol
                .replace_steps_from(2, vec![(self.radius_prompt(protocol), StepKind::Distance)]);
        } else if protocol.step_index < 2 && protocol.steps().len() > 2 {
            protocol.replace_steps_from(2, Vec::new());
        }
    }

    fn distance_step(protocol: &Protocol) -> bool {
        protocol
            .steps()
            .get(protocol.step_index)
            .is_some_and(|s| s.1 == StepKind::Distance)
    }

    fn last_point(&self, protocol: &Protocol) -> Option<P3> {
        if let Some(p) = self.radius_base {
            return Some(p);
        }
        if let Some(p) = self.picks[1].or(self.picks[0]) {
            return Some(p);
        }
        protocol.args.iter().rev().find_map(|a| match a {
            Arg::Point(p) => Some(*p),
            _ => None,
        })
    }

    pub fn preview_points(&self) -> Vec<P3> {
        self.radius_base.into_iter().collect()
    }

    fn name(&self) -> &'static str {
        if self.chamfer {
            "Chamfer"
        } else {
            "Fillet"
        }
    }

    pub fn set_tolerance(&mut self, tol: f64) -> Result<(), Error> {
        if !(tol.is_finite() && tol > 0.0) {
            return Err(Error::Malformed);
        }
        self.tol = tol;
        Ok(())
    }

    fn number_step(protocol: &Protocol) -> bool {
        protocol
            .steps()
            .get(protocol.step_index)
            .is_some_and(|s| s.1 == StepKind::Number)
    }

    pub fn role(&self, protocol: &Protocol) -> u32 {
        if self.chosen.is_some() && self.fed.len() < 2 {
            ROLE_CURVES
        } else if protocol.has_pending_option()
            || Self::number_step(protocol)
            || Self::distance_step(protocol)
        {
            ROLE_VALUE
        } else {
            ROLE_SELECT
        }
    }

    /// The prompt; Chamfer shows its distances (MEASURED `ChamferCmd.prompt`).
    pub fn prompt(&self, protocol: &Protocol) -> Option<String> {
        if !self.chamfer {
            return None;
        }
        let d = distances(protocol);
        let shown = format!("( Distances={},{}", format_num(d[0]), format_num(d[1]));
        Some(protocol.prompt().replacen("( Distances", &shown, 1))
    }

    fn chosen_names(protocol: &Protocol) -> Vec<String> {
        protocol
            .args
            .iter()
            .filter_map(|a| match a {
                Arg::Text(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    fn finish_or_wait_curves(&mut self, protocol: &Protocol) -> Step {
        if self.fed.len() < 2 {
            return Step::stay(None);
        }
        match self.plan(protocol) {
            Ok(request) => {
                self.planned = Some(request);
                Step::execute()
            }
            Err(message) => Step::finish(Some(message)),
        }
    }

    fn finish_dynamic_radius(&mut self, protocol: &mut Protocol, radius: f64) -> Step {
        self.radius_base = None;
        self.radius_confirmed = true;
        protocol.args.push(Arg::Number(radius));
        protocol.step_index = protocol.steps().len();
        self.finish_or_wait_curves(protocol)
    }

    fn accept_radius_point(&mut self, protocol: &mut Protocol, pt: P3) -> Result<Step, Error> {
        if !pt.iter().all(|v| v.is_finite()) {
            return Err(Error::Malformed);
        }
        let Some(base) = self.radius_base else {
            self.radius_base = Some(pt);
            self.sync_dynamic_step(protocol);
            return Ok(Step::stay(None));
        };
        let typed = Self::current_radius(protocol);
        let r = narwhal_pure_core::fillet_dynamic_preview::resolve_dynamic_radius(
            true,
            Some(base),
            Some(pt),
            typed,
        )
        .map_err(|_| Error::Malformed)?;
        let Some(r) = r.filter(|r| *r > 0.0) else {
            return Ok(Step::stay(Some(
                "Fillet: the radius must be positive".into(),
            )));
        };
        protocol.set_option_value("Radius", Value::Number(r));
        Ok(self.finish_dynamic_radius(protocol, r))
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let at = protocol.step_index;
        if self.chosen.is_some()
            && (self.fed.len() < 2 || self.chamfer || !self.dynamic_enabled(protocol) || at != 2)
        {
            return Err(Error::Unsupported);
        }
        let (line, point, cursor) = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{} cancelled", self.name())))),
            Input::Enter => ("", None, None),
            Input::Point(p) => ("", Some(p), None),
            Input::Text(t) => (t, None, None),
            Input::TextWithCursor(t, p) => (t, None, Some(p)),
            _ => return Err(Error::Unsupported),
        };
        let dynamic_step = !self.chamfer
            && self.dynamic_enabled(protocol)
            && at == 2
            && !protocol.has_pending_option();
        if let Some(pt) = point {
            if !dynamic_step {
                return Err(Error::Unsupported);
            }
            return self.accept_radius_point(protocol, pt);
        }
        let typed = crate::protocol::strip(line);
        if dynamic_step {
            if typed.is_empty() {
                if self.radius_base.is_some() {
                    return Ok(Step::finish(Some("Fillet cancelled".into())));
                }
                let r = Self::current_radius(protocol);
                return Ok(self.finish_dynamic_radius(protocol, r));
            }
            if !protocol.matches_option(line, ctx) {
                if let Ok(value) = crate::text::parse_number(typed, ctx.model_unit) {
                    if value.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                        return Ok(Step::stay(Some(
                            "Fillet: the radius must be positive".into(),
                        )));
                    }
                    protocol.set_option_value("Radius", Value::Number(value));
                    return Ok(self.finish_dynamic_radius(protocol, value));
                }
                let base = self.last_point(protocol);
                return match crate::text::parse_point(typed, &ctx.cplane, base, ctx.model_unit) {
                    Ok(pt) => self.accept_radius_point(protocol, pt),
                    Err(e) => Ok(Step::stay(Some(e))),
                };
            }
        }
        let number = Self::number_step(protocol) && !protocol.has_pending_option();
        let object = !number && !dynamic_step && !protocol.has_pending_option() && at < 2;
        let mut owned = String::new();
        if object && typed.is_empty() {
            // MEASURED `_TwoCurveCmd._feed_objects_step`: Enter takes the first selected
            // curve not already chosen.
            let chosen = Self::chosen_names(protocol);
            match ctx.selection.iter().find(|n| !chosen.contains(n)) {
                Some(fresh) => owned = fresh.clone(),
                None if ctx.selection.is_empty() => {
                    return Ok(Step::stay(Some("Nothing selected".into())))
                }
                None => return Ok(Step::stay(Some("Select a different curve".into()))),
            }
        } else if number && typed.is_empty() {
            // MEASURED `ChamferCmd._enter_default`: the first distance.
            owned = format!("{}", distances(protocol)[0]);
        }
        let text = if owned.is_empty() { line } else { &owned };
        let radius_before = Self::current_radius(protocol);
        let (mut step, event) = protocol.feed_text_with_option_event(text, ctx);
        match &event {
            Some(OptionEvent::Set(name, Value::Number(r))) if name == "Radius" => {
                if r.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                    protocol.set_option_value("Radius", Value::Number(radius_before));
                    return Ok(Step::stay(Some(
                        "Fillet: the radius must be positive".into(),
                    )));
                }
                self.sync_dynamic_step(protocol);
                return Ok(step);
            }
            Some(OptionEvent::Set(name, Value::Bool(enabled)))
                if name == "Dynamic" && !self.chamfer =>
            {
                if *enabled {
                    self.sync_dynamic_step(protocol);
                    return Ok(step);
                }
                self.radius_base = None;
                if at >= 2 {
                    self.radius_confirmed = true;
                    protocol.replace_steps_from(2, Vec::new());
                    protocol.step_index = 2;
                    return Ok(self.finish_or_wait_curves(protocol));
                }
                self.sync_dynamic_step(protocol);
                return Ok(step);
            }
            Some(OptionEvent::Mode(name)) if name == "Distances" && self.chamfer => {
                // MEASURED `ChamferCmd.on_mode`: the two numbers are asked for HERE.
                let mut tail = vec![
                    (
                        format!("{FIRST} <{:.3}>:", distances(protocol)[0]),
                        StepKind::Number,
                    ),
                    (format!("{SECOND}:"), StepKind::Number),
                ];
                tail.extend(protocol.steps()[at..].iter().cloned());
                protocol.replace_steps_from(at, tail);
                return Ok(Step::stay(None));
            }
            _ => {}
        }
        if number && protocol.step_index == at + 1 {
            if let Some(Arg::Number(value)) = protocol.args.last().cloned() {
                return Ok(self.took_distance(protocol, at, value));
            }
        }
        if object && protocol.step_index == at + 1 {
            if let Some(slot) = self.picks.get_mut(at) {
                *slot = cursor;
            }
        }
        if matches!(step.next, Next::Execute)
            || (object && at == 1 && protocol.step_index == 2 && self.chosen.is_none())
        {
            let names = Self::chosen_names(protocol);
            let (Some(n0), Some(n1)) = (names.first(), names.get(1)) else {
                return Ok(Step::finish(Some(format!(
                    "{}: select two curves",
                    self.name()
                ))));
            };
            self.chosen = Some([n0.clone(), n1.clone()]);
            if matches!(step.next, Next::Execute) {
                step = Step::stay(step.message);
            }
        }
        Ok(step)
    }

    /// MEASURED `ChamferCmd._feed`: a typed distance leaves its step; a negative one is asked
    /// again; the second default becomes the first distance just typed.
    fn took_distance(&mut self, protocol: &mut Protocol, at: usize, value: f64) -> Step {
        protocol.args.pop();
        let mut steps = protocol.steps().to_vec();
        let label = steps.remove(at).0;
        protocol.step_index = at;
        if value < 0.0 {
            return Step::stay(Some("Chamfer: a distance cannot be negative".into()));
        }
        let first = label.starts_with(FIRST);
        let mut d = distances(protocol);
        d[usize::from(!first)] = value;
        set_distances(protocol, d);
        if first && steps.get(at).is_some_and(|s| s.0.starts_with(SECOND)) {
            steps[at].0 = format!("{SECOND} <{value:.3}>:");
        }
        protocol.replace_steps_from(0, steps);
        protocol.step_index = at;
        Step::stay(None)
    }

    pub fn snapshot(&self, protocol: &Protocol) -> crate::divide::DivideSnapshot {
        let names = self
            .chosen
            .as_ref()
            .map_or_else(|| Self::chosen_names(protocol), |c| c.to_vec());
        crate::divide::DivideSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.steps().len(),
            role: self.role(protocol),
            flags: 0,
            curve_count: self.fed.len(),
            value: self.segs.len() as f64,
            names,
        }
    }

    /// One fed record: a segment of the next curve, or the whole curve.
    pub fn feed_curve(&mut self, protocol: &Protocol, curve: CurveData) -> Result<Step, Error> {
        let Some(chosen) = self.chosen.clone() else {
            return Err(Error::Unsupported);
        };
        let at = self.fed.len();
        if at >= 2 || curve.name != chosen[at] {
            return Err(Error::Malformed);
        }
        if curve.flags & SEGMENT == SEGMENT {
            if !curve.is_curve() || curve.nurbs().is_none() {
                return Err(Error::Malformed);
            }
            self.segs.push(curve);
            return Ok(Step::stay(None));
        }
        let segs = std::mem::take(&mut self.segs);
        self.fed.push(Fed { whole: curve, segs });
        if self.fed.len() < 2 {
            return Ok(Step::stay(None));
        }
        if !self.chamfer && self.dynamic_enabled(protocol) && !self.radius_confirmed {
            return Ok(Step::stay(None));
        }
        match self.plan(protocol) {
            Ok(request) => {
                self.planned = Some(request);
                Ok(Step::execute())
            }
            Err(message) => Ok(Step::finish(Some(message))),
        }
    }

    pub fn payload(&mut self) -> Option<Payload> {
        let request = self.planned.take()?;
        Some(if self.chamfer {
            Payload::CreateChamferCurves(request)
        } else {
            Payload::CreateFilletCurves(request)
        })
    }

    fn options(&self, protocol: &Protocol) -> Opts {
        let flag = |n: &str, d: bool| match protocol.option_value(n) {
            Some(Value::Bool(b)) => *b,
            _ => d,
        };
        let text = |n: &str| match protocol.option_value(n) {
            Some(Value::Text(t)) => t.clone(),
            _ => String::new(),
        };
        let radius = match protocol.option_value("Radius") {
            Some(Value::Number(r)) => *r,
            _ => 1.0,
        };
        Opts {
            radius,
            dists: distances(protocol),
            trim: flag("Trim", true),
            join: flag("Join", false),
            ext_other: if text("ExtendOtherCurvesBy") == "Smooth" {
                ExtKind::Smooth
            } else {
                ExtKind::Line
            },
            ext_arcs: if text("ExtendArcsBy") == "Line" {
                cf::EXTEND_ARCS_LINE
            } else {
                cf::EXTEND_ARCS_ARC
            },
        }
    }

    /// Display-only dynamic Fillet preview (arc + optional trimmed curves) via `pure_core`.
    pub fn preview(&self, protocol: &Protocol, cursor: Option<P3>) -> Option<Vec<Vec<P3>>> {
        use narwhal_pure_core::fillet_dynamic_preview::{
            fillet_arc_preview_packet, resolve_dynamic_radius, DEFAULT_ARC_SEGMENTS,
        };
        if self.chamfer
            || !self.dynamic_enabled(protocol)
            || protocol.step_index != 2
            || self.fed.len() < 2
        {
            return None;
        }
        if let Some(cur) = cursor {
            if !cur.iter().all(|v| v.is_finite()) {
                return Some(Vec::new());
            }
        }
        let radius = match resolve_dynamic_radius(
            true,
            self.radius_base,
            cursor,
            Self::current_radius(protocol),
        ) {
            Ok(Some(r)) => r,
            Ok(None) | Err(_) => return Some(Vec::new()),
        };
        let mut o = self.options(protocol);
        o.radius = radius;
        let Ok(planned) = self.plan_with_opts(o) else {
            return Some(Vec::new());
        };
        let Some(arc_nurbs) = planned.arc.data.as_ref().and_then(|d| d.nurbs()) else {
            return Some(Vec::new());
        };
        let (t0, t1_dom) = arc_nurbs.domain();
        let t1 = arc_nurbs.point(t0);
        let mid = arc_nurbs.point(0.5 * (t0 + t1_dom));
        let t2 = arc_nurbs.point(t1_dom);
        let trim_rows: Vec<Vec<P3>> = planned
            .trim_curves
            .iter()
            .filter_map(|c| sample_output_curve(c, DEFAULT_ARC_SEGMENTS))
            .take(64)
            .collect();
        let extra_refs: Vec<&[P3]> = trim_rows.iter().map(Vec::as_slice).collect();
        match fillet_arc_preview_packet(true, t1, mid, t2, &extra_refs, DEFAULT_ARC_SEGMENTS) {
            Ok(packet) => Some(packet.rows()),
            Err(_) => Some(Vec::new()),
        }
    }

    /// MEASURED `FilletCmd.execute` / `ChamferCmd.execute` and `_TwoCurveCmd._commit`.
    fn plan(&self, protocol: &Protocol) -> Result<CornerRequest, String> {
        self.plan_with_opts(self.options(protocol))
            .map(|p| p.request)
    }

    fn plan_with_opts(&self, o: Opts) -> Result<PlannedCorner, String> {
        let n = self.name();
        let (Some(fa), Some(fb)) = (self.fed.first(), self.fed.get(1)) else {
            return Err(format!("{n}: select two curves"));
        };
        let what = if self.chamfer {
            format!(
                "chamfer {},{}",
                format_num(o.dists[0]),
                format_num(o.dists[1])
            )
        } else {
            format!("fillet R{}", format_num(o.radius))
        };
        let same = fa.whole.name.to_lowercase() == fb.whole.name.to_lowercase();
        if !self.chamfer && same {
            if let [Some(p0), Some(p1)] = self.picks {
                return self.one_curve(fa, p0, p1, &o, &what);
            }
        }
        if same {
            return Err(format!("{n}: select two DIFFERENT curves"));
        }
        for f in [fa, fb] {
            if !f.whole.exists() {
                return Err(format!(
                    "No object named {}",
                    crate::text::repr(&f.whole.name)
                ));
            }
            if !f.whole.is_curve() || f.whole.nurbs().is_none() {
                return Err(format!("{n}: {} is not a curve", f.whole.name));
            }
        }
        // MEASURED `FilletCmd._picked_segment`: a click on a joined curve means its segment.
        let picked = |f: &Fed, pick: Option<P3>| -> Option<usize> {
            if self.chamfer || f.segs.len() < 2 {
                return None;
            }
            segment_near(&f.segs, pick?)
        };
        let (sa, sb) = (picked(fa, self.picks[0]), picked(fb, self.picks[1]));
        let ca = sa.and_then(|i| fa.segs.get(i)).unwrap_or(&fa.whole);
        let cb = sb.and_then(|i| fb.segs.get(i)).unwrap_or(&fb.whole);
        let corner = if self.chamfer {
            chamfer(ca, cb, o.dists[0], o.dists[1], &o)
                .map_err(|e| format!("Unable to chamfer the curves: {e}"))?
        } else {
            fillet(ca, cb, o.radius, &o).map_err(|e| format!("{UNABLE} ({e})"))?
        };
        let mut ta = corner.a.unwrap_or_else(|| vec![copy(ca)]);
        let mut tb = corner.b.unwrap_or_else(|| vec![copy(cb)]);
        if o.trim && (sa.is_some() || sb.is_some()) {
            let rejoin = |f: &Fed, i: Option<usize>, t: Vec<OutputCurve>| match i {
                None => Some(t),
                Some(i) => {
                    let prefix = f.segs.get(..i)?;
                    let suffix = f.segs.get(i + 1..)?;
                    let mut chain: Vec<OutputCurve> = prefix.iter().map(copy).collect();
                    chain.extend(t);
                    chain.extend(suffix.iter().map(copy));
                    chain_ok(&chain, self.tol).then_some(chain)
                }
            };
            let new_a = rejoin(fa, sa, ta);
            let new_b = rejoin(fb, sb, tb);
            match (new_a, new_b) {
                (Some(a), Some(b)) => (ta, tb) = (a, b),
                (a, _) => {
                    let which = if a.is_none() {
                        &fa.whole.name
                    } else {
                        &fb.whole.name
                    };
                    return Err(format!(
                        "{n}: filleting that segment would cut {which} in two -- not \
                         implemented yet (nothing changed)"
                    ));
                }
            }
        }
        let arc_preview = corner.curve.clone();
        let trim_preview: Vec<OutputCurve> = if o.trim {
            ta.iter().chain(tb.iter()).cloned().collect()
        } else {
            Vec::new()
        };
        let names = vec![fa.whole.name.clone(), fb.whole.name.clone()];
        let kind_word = what.split(' ').next().unwrap_or("").to_owned();
        if o.join {
            if !o.trim {
                return Err(format!(
                    "{n}: Join needs Trim=Yes (an untrimmed curve does not end at the \
                     {kind_word})"
                ));
            }
            let joined = join3(ta, corner.curve, tb, self.tol).ok_or_else(|| {
                format!("{n}: the {kind_word} did not join to the trimmed curves (nothing changed)")
            })?;
            return Ok(PlannedCorner {
                request: CornerRequest {
                    names,
                    actions: [REPLACE, DELETE],
                    flags: 0,
                    curves: group(joined, 0),
                    head: format!("{n}: {what} and joined"),
                    tail: String::new(),
                },
                arc: arc_preview,
                trim_curves: trim_preview,
            });
        }
        let mut curves = Vec::new();
        let actions = if o.trim {
            curves.extend(group(ta, 0));
            curves.extend(group(tb, 1));
            [REPLACE, REPLACE]
        } else {
            [KEEP, KEEP]
        };
        let mut c = corner.curve;
        (c.join, c.group) = (JOIN_NEW, 2);
        curves.push(c);
        Ok(PlannedCorner {
            request: CornerRequest {
                names,
                actions,
                flags: ADD_CORNER,
                curves,
                head: format!("{n}: {what}"),
                tail: if o.trim {
                    " (inputs trimmed)".into()
                } else {
                    String::new()
                },
            },
            arc: arc_preview,
            trim_curves: trim_preview,
        })
    }

    /// MEASURED `FilletCmd._fillet_one_curve` and `fillet.fillet_adjacent_segments`: both
    /// picks on ONE joined curve round the corner between the picked segments and keep it one
    /// curve.
    fn one_curve(
        &self,
        f: &Fed,
        p0: P3,
        p1: P3,
        o: &Opts,
        what: &str,
    ) -> Result<PlannedCorner, String> {
        let name = &f.whole.name;
        if !f.whole.is_curve() || f.whole.nurbs().is_none() {
            return Err(format!("Fillet: {name} is not a curve"));
        }
        if f.segs.len() < 2 {
            return Err("Fillet: select two DIFFERENT curves".into());
        }
        let segs = &f.segs;
        let count = segs.len();
        let closed = f.whole.closed();
        let unable = |e: String| format!("{UNABLE} ({e})");
        let dist = |p: P3| -> Vec<f64> {
            segs.iter()
                .map(|s| {
                    s.nurbs()
                        .map_or(f64::INFINITY, |n| search(&n, p, s.closed()).distance)
                })
                .collect()
        };
        let starts: Vec<P3> = segs.iter().map(|s| ends(s).0).collect();
        let stops: Vec<P3> = segs.iter().map(|s| ends(s).1).collect();
        let (i, j) =
            cf::pick_corner_segments(&dist(p0), &dist(p1), closed, &starts, &stops, p0, p1)
                .map_err(|c| unable(static_error(c)))?;
        let (first, second) =
            cf::validate_adjacent_pair(count, closed, i, j, None).map_err(|c| {
                unable(if c == cf::ERR_NOT_ADJACENT {
                    format!(
                        "segments {} and {} of that curve do not meet at a corner -- filleting \
                     them is not implemented yet",
                        i + 1,
                        j + 1
                    )
                } else {
                    static_error(c)
                })
            })?;
        let plain = Opts {
            ext_other: ExtKind::Line,
            ..*o
        };
        let (Some(seg_first), Some(seg_second)) = (segs.get(first), segs.get(second)) else {
            return Err(unable(static_error(cf::ERR_INPUT)));
        };
        let corner = fillet(seg_first, seg_second, o.radius, &plain).map_err(unable)?;
        if closed && count == 2 {
            let near = [0, 1, 2].map(|k| (p0[k] + p1[k]) / 2.0);
            let mid = midpoint(&corner.curve).ok_or_else(|| unable(static_error(cf::ERR_INPUT)))?;
            let (Some(s0), Some(s1)) = (stops.first(), stops.get(1)) else {
                return Err(unable(static_error(cf::ERR_INPUT)));
            };
            cf::validate_adjacent_pair(count, true, i, j, Some((*s0, *s1, near, mid)))
                .map_err(|c| unable(static_error(c)))?;
        }
        let arc_preview = corner.curve.clone();
        let names = vec![name.clone(), name.clone()];
        if !o.trim {
            let mut c = corner.curve;
            (c.join, c.group) = (JOIN_NEW, 2);
            return Ok(PlannedCorner {
                request: CornerRequest {
                    names,
                    actions: [KEEP, KEEP],
                    flags: ADD_CORNER,
                    curves: vec![c],
                    head: format!("Fillet: {what}"),
                    tail: String::new(),
                },
                arc: arc_preview,
                trim_curves: Vec::new(),
            });
        }
        let ta = corner.a.unwrap_or_else(|| vec![copy(seg_first)]);
        let tb = corner.b.unwrap_or_else(|| vec![copy(seg_second)]);
        let trim_preview: Vec<OutputCurve> = ta.iter().chain(tb.iter()).cloned().collect();
        let mut chain: Vec<OutputCurve> = Vec::new();
        if first < second {
            let prefix = segs.get(..first).unwrap_or(&[]);
            let suffix = segs.get(second + 1..).unwrap_or(&[]);
            chain.extend(prefix.iter().map(copy));
            chain.extend(ta);
            chain.push(corner.curve);
            chain.extend(tb);
            chain.extend(suffix.iter().map(copy));
        } else {
            // The seam corner of a closed curve: last segment -> arc -> first segment.
            let mid_segs = segs.get(1..count.saturating_sub(1)).unwrap_or(&[]);
            chain.extend(tb);
            chain.extend(mid_segs.iter().map(copy));
            chain.extend(ta);
            chain.push(corner.curve);
        }
        if !chain_ok(&chain, self.tol) {
            return Err(
                "Fillet: the fillet did not join back into one curve (nothing changed)".into(),
            );
        }
        Ok(PlannedCorner {
            request: CornerRequest {
                names,
                actions: [REPLACE, KEEP],
                flags: 0,
                curves: group(chain, 0),
                head: format!(
                    "Fillet: {what} at the corner of segments {} and {} of {name}",
                    i + 1,
                    j + 1
                ),
                tail: String::new(),
            },
            arc: arc_preview,
            trim_curves: trim_preview,
        })
    }
}

/// The options one fillet or chamfer reads.
#[derive(Clone, Copy, Debug)]
pub struct Opts {
    pub radius: f64,
    pub dists: [f64; 2],
    pub trim: bool,
    pub join: bool,
    pub ext_other: ExtKind,
    pub ext_arcs: u32,
}

/// The corner curve and each input's replacement chain (`None`: unchanged).
#[derive(Clone, Debug, PartialEq)]
pub struct Corner {
    pub curve: OutputCurve,
    pub a: Option<Vec<OutputCurve>>,
    pub b: Option<Vec<OutputCurve>>,
}

fn group(chain: Vec<OutputCurve>, g: u32) -> Vec<OutputCurve> {
    chain
        .into_iter()
        .map(|mut c| {
            (c.join, c.group) = (JOIN_JOINED, g);
            c
        })
        .collect()
}

// --- small vector helpers -------------------------------------------------------------

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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
fn dist(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}
fn unit(a: P3) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l > 0.0 && l.is_finite()).then(|| [a[0] / l, a[1] / l, a[2] / l])
}

fn ends(c: &CurveData) -> (P3, P3) {
    match c.nurbs() {
        Some(n) => {
            let (t0, t1) = n.domain();
            (n.point(t0), n.point(t1))
        }
        None => ([f64::NAN; 3], [f64::NAN; 3]),
    }
}

fn out_ends(c: &OutputCurve) -> (P3, P3) {
    c.data.as_ref().map_or(([f64::NAN; 3], [f64::NAN; 3]), ends)
}

fn midpoint(c: &OutputCurve) -> Option<P3> {
    let n = c.data.as_ref()?.nurbs()?;
    let (t0, t1) = n.domain();
    Some(n.point(0.5 * (t0 + t1)))
}

// --- exact output curves ---------------------------------------------------------------

fn line(a: P3, b: P3) -> Option<OutputCurve> {
    let len = dist(a, b);
    let cvs = [a[0], a[1], a[2], 1.0, b[0], b[1], b[2], 1.0];
    OutputCurve::new(KIND_LINE, JOIN_JOINED, 0, 1, false, &[0.0, len], &cvs).ok()
}

/// `NurbsCurve.CreateFromArc(Arc(s, m, e))`: the exact rational arc from `s` through `m` to
/// `e`, or `None` when the points do not make an arc.
fn arc3(s: P3, m: P3, e: P3) -> Option<OutputCurve> {
    let (u, v) = (sub(m, s), sub(e, s));
    let w = cross(u, v);
    let ww = dot(w, w);
    if !(ww > 0.0 && ww.is_finite()) {
        return None;
    }
    let (k, l) = (cross(w, u), cross(v, w));
    let (vv, uu) = (dot(v, v), dot(u, u));
    let f = 0.5 / ww;
    let center = [0, 1, 2].map(|i| s[i] + (k[i] * vv + l[i] * uu) * f);
    let xaxis = unit(sub(s, center))?;
    let zaxis = unit(cross(sub(s, center), sub(m, center)))?;
    let yaxis = cross(zaxis, xaxis);
    let radius = dist(s, center);
    let rel = sub(e, center);
    let mut angle = dot(rel, yaxis).datan2(dot(rel, xaxis));
    if angle <= 0.0 {
        angle += TAU;
    }
    let (knots, cvs) = arc_nurbs(center, xaxis, yaxis, radius, (0.0, angle))?;
    OutputCurve::new(KIND_ARC, JOIN_JOINED, 0, 2, true, &knots, &cvs).ok()
}

fn bezier(q: [P3; 4]) -> Option<OutputCurve> {
    let cvs: Vec<f64> = q.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    OutputCurve::new(KIND_NURBS, JOIN_JOINED, 0, 3, false, &knots, &cvs).ok()
}

/// The class a piece of `c` is rebuilt as: a line or polyline stays one, an arc an arc.
fn kind_of(c: &CurveData, cv_count: usize) -> u32 {
    if c.degree == 1 && !c.rational {
        if cv_count == 2 {
            KIND_LINE
        } else {
            KIND_POLYLINE
        }
    } else if c.degree == 2 && c.flags & CURVE_KIND_ARC != 0 {
        KIND_ARC
    } else {
        KIND_NURBS
    }
}

fn output(c: &CurveData, knots: &[f64], cvs: &[f64]) -> Option<OutputCurve> {
    let kind = kind_of(c, cvs.len() / 4);
    let degree = u32::try_from(c.degree).ok()?;
    OutputCurve::new(kind, JOIN_JOINED, 0, degree, c.rational, knots, cvs)
        .or_else(|_| OutputCurve::new(KIND_NURBS, JOIN_JOINED, 0, degree, c.rational, knots, cvs))
        .ok()
}

/// `c` itself, exactly as fed.
fn copy(c: &CurveData) -> OutputCurve {
    output(c, &c.knots, &c.cvs).expect("fed curve data is valid output data")
}

/// `Curve.Trim(a, b)`: the exact piece of `c` over `[a, b]` (openNURBS `Trim`).
/// OURS: a piece of a polycurve or free-form curve comes back as ONE exact NURBS curve (its
/// kinks kept as full-multiplicity knots), not as a polycurve the way the Python path split it.
fn piece(c: &CurveData, a: f64, b: f64) -> Option<OutputCurve> {
    let (knots, cvs) = trimmed(c.degree + 1, c.rational, &c.knots, &c.cvs, a, b)?;
    output(c, &knots, &cvs)
}

fn flipped(c: &OutputCurve) -> Option<OutputCurve> {
    let d = c.data.as_ref()?;
    let (knots, cvs) = reversed(&d.knots, &d.cvs);
    let degree = u32::try_from(d.degree).ok()?;
    OutputCurve::new(c.kind, c.join, c.group, degree, d.rational, &knots, &cvs).ok()
}

// --- join ------------------------------------------------------------------------------

/// Every piece starts where the one before it ends (within `tol`).
pub fn chain_ok(chain: &[OutputCurve], tol: f64) -> bool {
    chain
        .windows(2)
        .all(|w| dist(out_ends(&w[0]).1, out_ends(&w[1]).0) <= tol)
}

/// `chain` run so that it ENDS at `p` (reversed when it starts there), or `None`.
fn ending_at(chain: Vec<OutputCurve>, p: P3, tol: f64) -> Option<Vec<OutputCurve>> {
    let (first, last) = (out_ends(chain.first()?).0, out_ends(chain.last()?).1);
    if dist(last, p) <= tol {
        return Some(chain);
    }
    if dist(first, p) <= tol {
        return chain.iter().rev().map(flipped).collect();
    }
    None
}

/// MEASURED `_TwoCurveCmd._commit` Join=Yes: the trimmed first curve, the corner curve and
/// the trimmed second curve as ONE chain, or `None` when they do not meet end to end.
pub fn join3(
    a: Vec<OutputCurve>,
    corner: OutputCurve,
    b: Vec<OutputCurve>,
    tol: f64,
) -> Option<Vec<OutputCurve>> {
    let (s, e) = out_ends(&corner);
    let a = ending_at(a, s, tol)?;
    let b: Vec<OutputCurve> = ending_at(b, e, tol)?
        .iter()
        .rev()
        .map(flipped)
        .collect::<Option<_>>()?;
    let mut chain = a;
    chain.push(corner);
    chain.extend(b);
    chain_ok(&chain, tol).then_some(chain)
}

// --- primitives --------------------------------------------------------------------------

/// `Curve.IsLinear()`: an open curve whose control points lie in order on the chord.
fn line_of(c: &CurveData) -> Option<(P3, P3)> {
    const ZERO_TOL: f64 = 2.328_306_436_538_696_3e-10; // ON_ZERO_TOLERANCE
    if c.closed() {
        return None;
    }
    let (s, e) = ends(c);
    let dir = unit(sub(e, s))?;
    let mut last = f64::NEG_INFINITY;
    for cv in c.cvs.chunks_exact(4) {
        let p = [cv[0] / cv[3], cv[1] / cv[3], cv[2] / cv[3]];
        let rel = sub(p, s);
        let along = dot(rel, dir);
        let off = sub(rel, [dir[0] * along, dir[1] * along, dir[2] * along]);
        if dot(off, off).sqrt() > ZERO_TOL || along < last - ZERO_TOL {
            return None;
        }
        last = along;
    }
    Some((s, e))
}

/// `Curve.TryGetArc()` read from the exact data the host flagged as an arc: centre, plane
/// (X toward the start), radius and the angle interval `[0, sweep]`; a closed one is a circle.
fn arc_of(c: &CurveData) -> Option<Primitive3> {
    if c.flags & CURVE_KIND_ARC == 0 {
        return None;
    }
    let n = c.nurbs()?;
    let (t0, t1) = n.domain();
    let [a, ta] = n.point_and_tangent(t0);
    let m = n.point(0.5 * (t0 + t1));
    let far = if c.closed() {
        n.point(t0 + 0.25 * (t1 - t0))
    } else {
        n.point(t1)
    };
    let (u, v) = (sub(m, a), sub(far, a));
    let w = cross(u, v);
    let ww = dot(w, w);
    if ww.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let (k, l) = (cross(w, u), cross(v, w));
    let (vv, uu) = (dot(v, v), dot(u, u));
    let center = [0, 1, 2].map(|i| a[i] + (k[i] * vv + l[i] * uu) * (0.5 / ww));
    let x_axis = unit(sub(a, center))?;
    let z_axis = unit(cross(x_axis, ta))?;
    let y_axis = cross(z_axis, x_axis);
    let radius = dist(a, center);
    let plane = Plane3 {
        origin: center,
        x_axis,
        y_axis,
        z_axis,
    };
    if c.closed() {
        return Some(Primitive3::Circle {
            center,
            radius,
            plane,
        });
    }
    let rel = sub(n.point(t1), center);
    let mut end_angle = dot(rel, y_axis).datan2(dot(rel, x_axis));
    if end_angle <= 0.0 {
        end_angle += TAU;
    }
    Some(Primitive3::Arc {
        center,
        radius,
        plane,
        start_angle: 0.0,
        end_angle,
    })
}

/// MEASURED `fillet._primitive`: an arc or circle first, then a line.
fn primitive(c: &CurveData) -> Option<Primitive3> {
    arc_of(c).or_else(|| line_of(c).map(|(p0, p1)| Primitive3::Line { p0, p1 }))
}

fn is_arc(p: &Option<Primitive3>) -> bool {
    matches!(p, Some(Primitive3::Arc { .. }))
}

fn arc_point(center: P3, r: f64, plane: &Plane3, angle: f64) -> P3 {
    let (s, c) = angle.dsin_cos();
    [0, 1, 2].map(|i| center[i] + r * (c * plane.x_axis[i] + s * plane.y_axis[i]))
}

// --- trims and extensions ----------------------------------------------------------------

type Trimmed = Result<Option<Vec<OutputCurve>>, String>;

fn exact(c: Option<OutputCurve>) -> Result<OutputCurve, String> {
    c.ok_or_else(|| "the result curve could not be built exactly".to_owned())
}

/// The line `from -> to` in `c`'s own direction (`from_is_start`).
fn oriented_line(from: P3, to: P3, from_is_start: bool) -> Result<OutputCurve, String> {
    exact(if from_is_start {
        line(from, to)
    } else {
        line(to, from)
    })
}

/// MEASURED `fillet._trim_input`: a line or arc shortened to end at `tan`, keeping the far
/// end; a circle is unchanged. The piece keeps the curve's direction.
fn trim_input(prim: &Primitive3, tan: P3) -> Trimmed {
    match *prim {
        Primitive3::Line { p0, p1 } => {
            let start_is_far = dist(p0, tan) >= dist(p1, tan);
            let far = if start_is_far { p0 } else { p1 };
            Ok(Some(vec![oriented_line(far, tan, start_is_far)?]))
        }
        Primitive3::Circle { .. } => Ok(None),
        Primitive3::Arc {
            center,
            radius,
            plane,
            start_angle: sa,
            end_angle: ea,
        } => {
            let rel = sub(tan, center);
            let at = dot(rel, plane.y_axis).datan2(dot(rel, plane.x_axis));
            let tan_angle = sa + (at - sa).rem_euclid(TAU);
            let (s3, e3) = (
                arc_point(center, radius, &plane, sa),
                arc_point(center, radius, &plane, ea),
            );
            let start_is_far = dist(s3, tan) >= dist(e3, tan);
            let far_angle = if start_is_far { sa } else { ea };
            let far = arc_point(center, radius, &plane, far_angle);
            let mid = arc_point(center, radius, &plane, 0.5 * (far_angle + tan_angle));
            let arc = if start_is_far {
                arc3(far, mid, tan)
            } else {
                arc3(tan, mid, far)
            };
            Ok(Some(vec![exact(arc)?]))
        }
    }
}

/// MEASURED `fillet._trim_or_extend_input`: trim, or run an arc on along its circle
/// (ExtendArcsBy=Arc), or join a tangent line to it (ExtendArcsBy=Line).
fn trim_or_extend(c: &CurveData, prim: &Primitive3, pt: P3, mode: u32, anchor: P3) -> Trimmed {
    match mode {
        cf::EXT_MODE_NONE => trim_input(prim, pt),
        cf::EXT_MODE_ARC_START_ARC | cf::EXT_MODE_ARC_END_ARC => {
            let Primitive3::Arc {
                center,
                radius,
                plane,
                start_angle,
                end_angle,
            } = *prim
            else {
                return Err(format!("unsupported arc extension mode: {mode}"));
            };
            let at_end = mode == cf::EXT_MODE_ARC_END_ARC;
            let kept = arc_point(
                center,
                radius,
                &plane,
                if at_end { start_angle } else { end_angle },
            );
            let arc = if at_end {
                arc3(kept, anchor, pt)
            } else {
                arc3(pt, anchor, kept)
            };
            Ok(Some(vec![exact(arc)?]))
        }
        cf::EXT_MODE_ARC_START_LINE | cf::EXT_MODE_ARC_END_LINE => {
            if dist(anchor, pt) <= 1e-9 {
                return Ok(None);
            }
            if mode == cf::EXT_MODE_ARC_END_LINE {
                Ok(Some(vec![copy(c), exact(line(anchor, pt))?]))
            } else {
                Ok(Some(vec![exact(line(pt, anchor))?, copy(c)]))
            }
        }
        _ => Err(format!("unsupported arc extension mode: {mode}")),
    }
}

/// The closest parameter of `p` on `c` and the domain, or `None` for a closed curve (one
/// split point does not cut it in two) or a point at an end.
fn split_param(c: &CurveData, p: P3) -> Option<(f64, f64, f64)> {
    let n = c.nurbs()?;
    if c.closed() {
        return None;
    }
    let (t0, t1) = n.domain();
    let t = search(&n, p, false).t;
    (t0 < t && t < t1).then_some((t0, t, t1))
}

/// MEASURED `fillet._trim_at_point`: `c` cut at `foot`, keeping the piece whose far end is
/// farther from the other curve's point `other`.
fn trim_at_point(c: &CurveData, foot: P3, other: P3) -> Trimmed {
    let Some((t0, t, t1)) = split_param(c, foot) else {
        return Ok(None);
    };
    let (s, e) = ends(c);
    let far = |a: P3, b: P3| if dist(a, foot) < dist(b, foot) { b } else { a };
    let keep_first = dist(far(s, c_point(c, t)), other) >= dist(far(c_point(c, t), e), other);
    let p = if keep_first {
        piece(c, t0, t)
    } else {
        piece(c, t, t1)
    };
    Ok(p.map(|p| vec![p]))
}

fn c_point(c: &CurveData, t: f64) -> P3 {
    c.nurbs().map_or([f64::NAN; 3], |n| n.point(t))
}

/// MEASURED `fillet._trim_at_point_keep_end`: cut at `foot`, keeping the start or end side.
fn trim_keep_end(c: &CurveData, foot: P3, keep_start: bool) -> Trimmed {
    let Some((t0, t, t1)) = split_param(c, foot) else {
        return Ok(None);
    };
    let p = if keep_start {
        piece(c, t0, t)
    } else {
        piece(c, t, t1)
    };
    Ok(p.map(|p| vec![p]))
}

/// MEASURED `fillet._apply_smooth_trim`: join the computed extension, or trim.
fn apply_smooth_trim(
    c: &CurveData,
    ext: Option<SmoothExtension>,
    foot: P3,
    other: P3,
    as_line: bool,
) -> Trimmed {
    match ext {
        Some(x) if x.end == cf::EXT_START || x.end == cf::EXT_END => {
            let seg = exact(if as_line {
                line(x.cvs[0], x.cvs[3])
            } else {
                bezier(x.cvs)
            })?;
            Ok(Some(if x.end == cf::EXT_START {
                vec![seg, copy(c)]
            } else {
                vec![copy(c), seg]
            }))
        }
        Some(x) if x.end == cf::EXT_TRIM_FROM_START || x.end == cf::EXT_TRIM_FROM_END => {
            trim_keep_end(c, foot, x.end != cf::EXT_TRIM_FROM_START)
        }
        _ => trim_at_point(c, foot, other),
    }
}

// --- the solvers' refusals -------------------------------------------------------------

/// MEASURED `native_fillet._STATIC_ERRORS`.
fn static_error(code: i32) -> String {
    match code {
        cf::ERR_NONPOSITIVE_RADIUS => "fillet radius must be positive".into(),
        cf::ERR_PARALLEL => "fillet/chamfer: the lines are parallel and do not meet".into(),
        cf::ERR_NEGATIVE_DIST => "chamfer distances must be non-negative".into(),
        cf::ERR_CONCENTRIC => "fillet: the two circles are concentric; no corner".into(),
        cf::ERR_COINCIDENT_TANGENTS => {
            "fillet: the tangent points coincide; no corner at this radius".into()
        }
        cf::ERR_NO_HITS => "chamfer: the curves do not meet; there is no corner to cut".into(),
        cf::ERR_SAME_SEGMENT => "both picks are on the same segment -- pick the two segments \
                                 on either side of the corner"
            .into(),
        cf::ERR_WRONG_CORNER => "the fillet fits only at the OTHER corner of this two-segment \
                                 curve -- filleting the picked corner is not implemented yet"
            .into(),
        cf::ERR_INPUT => "fillet/chamfer: malformed or non-finite input".into(),
        other => format!("the corner solver refused these curves (code {other})"),
    }
}

fn no_fit(radius: f64) -> String {
    format!(
        "fillet radius {} does not fit between these curves (no tangent arc lands on both \
         within their extents)",
        py_repr_float(radius)
    )
}

fn general_fillet_error(code: i32, radius: f64) -> String {
    match code {
        cf::ERR_PARALLEL => "fillet: the curves are tangent or parallel at their nearest \
                             approach; there is no corner to round"
            .into(),
        cf::ERR_NO_CONVERGENCE => format!(
            "fillet radius {} does not fit between these curves (Newton refinement did not \
             converge to a tangent arc within their extents)",
            py_repr_float(radius)
        ),
        c => static_error(c),
    }
}

fn general_chamfer_error((code, arm_a, arm_b): (i32, f64, f64), da: f64, db: f64) -> String {
    if code == cf::ERR_DIST_TOO_LARGE {
        let use_b = arm_b > 0.0 && db > arm_b + 1e-9;
        let (d, arm) = if use_b { (db, arm_b) } else { (da, arm_a) };
        return format!(
            "chamfer distance {} exceeds the available curve length {arm:.4}",
            py_repr_float(d)
        );
    }
    static_error(code)
}

const COINCIDE: &str = "fillet: the tangent points coincide (the curves are tangent, so there \
is no corner to round at this radius)";

// --- fillet and chamfer ------------------------------------------------------------------

/// MEASURED `fillet.fillet_curves`: the fillet arc of `radius` between `a` and `b` and each
/// input trimmed (or extended) to its tangent point.
pub fn fillet(a: &CurveData, b: &CurveData, radius: f64, o: &Opts) -> Result<Corner, String> {
    if radius.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return Err(static_error(cf::ERR_NONPOSITIVE_RADIUS));
    }
    let (pa, pb) = (primitive(a), primitive(b));
    let (Some(xa), Some(xb)) = (pa, pb) else {
        return fillet_general(a, b, radius, o, pa.is_none(), pb.is_none());
    };
    if let (Primitive3::Line { p0: a0, p1: a1 }, Primitive3::Line { p0: b0, p1: b1 }) = (xa, xb) {
        let sol = cf::fillet_lines(a0, a1, b0, b1, radius).map_err(|(c, tan, arm_a, arm_b)| {
            if c == cf::ERR_RADIUS_TOO_LARGE {
                format!(
                    "fillet radius {} too large for this corner (needs {tan:.4} along each \
                     arm, have {:.4})",
                    py_repr_float(radius),
                    arm_a.min(arm_b)
                )
            } else {
                static_error(c)
            }
        })?;
        let arc = arc3(sol.t1, sol.mid, sol.t2)
            .ok_or_else(|| static_error(cf::ERR_COINCIDENT_TANGENTS))?;
        let (ta, tb) = if o.trim {
            (
                Some(vec![oriented_line(
                    sol.far_a,
                    sol.t1,
                    dist(sol.far_a, a0) <= dist(sol.far_a, a1),
                )?]),
                Some(vec![oriented_line(
                    sol.far_b,
                    sol.t2,
                    dist(sol.far_b, b0) <= dist(sol.far_b, b1),
                )?]),
            )
        } else {
            (None, None)
        };
        return Ok(Corner {
            curve: arc,
            a: ta,
            b: tb,
        });
    }
    if is_arc(&pa) || is_arc(&pb) {
        let sol =
            cf::fillet_primitives_ext(xa, xb, radius, FILLET_TOL, o.ext_arcs).map_err(|c| {
                if c == cf::ERR_NO_FIT {
                    no_fit(radius)
                } else {
                    static_error(c)
                }
            })?;
        let arc = arc3(sol.ta3, sol.mid, sol.tb3).ok_or(COINCIDE)?;
        if !o.trim {
            return Ok(Corner {
                curve: arc,
                a: None,
                b: None,
            });
        }
        return Ok(Corner {
            curve: arc,
            a: trim_or_extend(a, &xa, sol.ta3, sol.ext_mode_a, sol.ext_anchor_a)?,
            b: trim_or_extend(b, &xb, sol.tb3, sol.ext_mode_b, sol.ext_anchor_b)?,
        });
    }
    let sol = cf::fillet_primitives(xa, xb, radius, FILLET_TOL).map_err(|c| {
        if c == cf::ERR_NO_FIT {
            no_fit(radius)
        } else {
            static_error(c)
        }
    })?;
    let arc = arc3(sol.ta3, sol.mid, sol.tb3).ok_or(COINCIDE)?;
    if !o.trim {
        return Ok(Corner {
            curve: arc,
            a: None,
            b: None,
        });
    }
    Ok(Corner {
        curve: arc,
        a: trim_input(&xa, sol.ta3)?,
        b: trim_input(&xb, sol.tb3)?,
    })
}

fn fillet_general(
    a: &CurveData,
    b: &CurveData,
    radius: f64,
    o: &Opts,
    free_a: bool,
    free_b: bool,
) -> Result<Corner, String> {
    let (Some(na), Some(nb)) = (a.nurbs(), b.nurbs()) else {
        return Err(static_error(cf::ERR_INPUT));
    };
    let sol = cf::fillet_general_nurbs_extended(
        o.ext_other,
        &na,
        a.closed(),
        &nb,
        b.closed(),
        free_a && !a.closed(),
        free_b && !b.closed(),
        radius,
        FILLET_TOL,
    )
    .map_err(|c| general_fillet_error(c, radius))?;
    let f = sol.fillet;
    let arc = arc3(f.fa3, f.mid, f.fb3).ok_or_else(|| static_error(cf::ERR_COINCIDENT_TANGENTS))?;
    if !o.trim {
        return Ok(Corner {
            curve: arc,
            a: None,
            b: None,
        });
    }
    let as_line = o.ext_other == ExtKind::Line;
    Ok(Corner {
        curve: arc,
        a: apply_smooth_trim(a, sol.ext_a, f.fa3, f.fb3, as_line)?,
        b: apply_smooth_trim(b, sol.ext_b, f.fb3, f.fa3, as_line)?,
    })
}

/// `intersect.curve_curve` point crossings (none when the curves overlap).
fn crossings(a: &CurveData, b: &CurveData) -> Result<Vec<(P3, f64, f64)>, String> {
    if detect_overlap(a, b, CHAMFER_TOL).is_some() {
        return Ok(Vec::new());
    }
    let hits = curve_curve_hits(view(a), view(b), CHAMFER_TOL, HIT_DEPTH)
        .ok_or("the intersection refuses this pair of curves")?;
    Ok(hits.iter().map(|h| (h.point, h.t_a, h.t_b)).collect())
}

/// MEASURED `fillet.chamfer_curves`: the straight chamfer cutting `da` back along `a` and
/// `db` along `b`, and each input trimmed (or extended) to it.
pub fn chamfer(a: &CurveData, b: &CurveData, da: f64, db: f64, o: &Opts) -> Result<Corner, String> {
    if da < 0.0 || db < 0.0 {
        return Err(static_error(cf::ERR_NEGATIVE_DIST));
    }
    let (pa, pb) = (primitive(a), primitive(b));
    if let (Some(Primitive3::Line { p0: a0, p1: a1 }), Some(Primitive3::Line { p0: b0, p1: b1 })) =
        (pa, pb)
    {
        let sol = cf::chamfer_lines(a0, a1, b0, b1, da, db).map_err(|(c, arm_a, arm_b)| {
            if c == cf::ERR_DIST_TOO_LARGE {
                format!(
                    "chamfer distances ({}, {}) exceed the arms ({arm_a:.4}, {arm_b:.4})",
                    py_repr_float(da),
                    py_repr_float(db)
                )
            } else {
                static_error(c)
            }
        })?;
        let seg = exact(line(sol.t1, sol.t2))?;
        let (ta, tb) = if o.trim {
            (
                Some(vec![oriented_line(
                    sol.far_a,
                    sol.t1,
                    dist(sol.far_a, a0) <= dist(sol.far_a, a1),
                )?]),
                Some(vec![oriented_line(
                    sol.far_b,
                    sol.t2,
                    dist(sol.far_b, b0) <= dist(sol.far_b, b1),
                )?]),
            )
        } else {
            (None, None)
        };
        return Ok(Corner {
            curve: seg,
            a: ta,
            b: tb,
        });
    }
    if let (Some(xa), Some(xb)) = (pa, pb) {
        if (is_arc(&pa) || is_arc(&pb)) && crossings(a, b)?.is_empty() {
            let sol = cf::chamfer_primitives_ext(xa, xb, da, db, CHAMFER_TOL, o.ext_arcs).map_err(
                |(c, _, _)| {
                    if c == cf::ERR_DIST_TOO_LARGE {
                        format!(
                            "chamfer distances ({}, {}) exceed the available curve length",
                            py_repr_float(da),
                            py_repr_float(db)
                        )
                    } else {
                        static_error(c)
                    }
                },
            )?;
            let seg = exact(line(sol.pa3, sol.pb3))?;
            if !o.trim {
                return Ok(Corner {
                    curve: seg,
                    a: None,
                    b: None,
                });
            }
            return Ok(Corner {
                curve: seg,
                a: trim_or_extend(a, &xa, sol.pa3, sol.ext_mode_a, sol.ext_anchor_a)?,
                b: trim_or_extend(b, &xb, sol.pb3, sol.ext_mode_b, sol.ext_anchor_b)?,
            });
        }
    }
    let (Some(na), Some(nb)) = (a.nurbs(), b.nurbs()) else {
        return Err(static_error(cf::ERR_INPUT));
    };
    let hits = crossings(a, b)?;
    if o.ext_other == ExtKind::Smooth || hits.is_empty() {
        let sol = cf::chamfer_general_nurbs_extended(
            o.ext_other,
            &na,
            a.closed(),
            &nb,
            b.closed(),
            &hits,
            pa.is_none() && !a.closed(),
            pb.is_none() && !b.closed(),
            da,
            db,
        )
        .map_err(|e| general_chamfer_error(e, da, db))?;
        let c = sol.chamfer;
        let seg = exact(line(c.pa3, c.pb3))?;
        if !o.trim {
            return Ok(Corner {
                curve: seg,
                a: None,
                b: None,
            });
        }
        let as_line = o.ext_other == ExtKind::Line;
        return Ok(Corner {
            curve: seg,
            a: apply_smooth_trim(a, sol.ext_a, c.pa3, c.pb3, as_line)?,
            b: apply_smooth_trim(b, sol.ext_b, c.pb3, c.pa3, as_line)?,
        });
    }
    let sol = cf::chamfer_general_nurbs(&na, a.closed(), &nb, b.closed(), &hits, da, db)
        .map_err(|e| general_chamfer_error(e, da, db))?;
    let seg = exact(line(sol.pa3, sol.pb3))?;
    if !o.trim {
        return Ok(Corner {
            curve: seg,
            a: None,
            b: None,
        });
    }
    Ok(Corner {
        curve: seg,
        a: trim_at_point(a, sol.pa3, sol.pb3)?,
        b: trim_at_point(b, sol.pb3, sol.pa3)?,
    })
}

fn sample_output_curve(c: &OutputCurve, segments: u32) -> Option<Vec<P3>> {
    let n = c.data.as_ref()?.nurbs()?;
    let (t0, t1) = n.domain();
    if !t0.is_finite() || !t1.is_finite() {
        return None;
    }
    if c.kind == KIND_LINE
        && c.data
            .as_ref()
            .is_some_and(|d| d.degree == 1 && d.cvs.len() == 8)
    {
        let p0 = n.point(t0);
        let p1 = n.point(t1);
        if p0.iter().chain(p1.iter()).all(|v| v.is_finite()) {
            return Some(vec![p0, p1]);
        }
        return None;
    }
    let count = usize::try_from(segments.max(1)).ok()?;
    let mut pts = Vec::with_capacity(count + 1);
    for i in 0..=count {
        let t = if i == 0 {
            t0
        } else if i == count {
            t1
        } else {
            t0 + (t1 - t0) * (i as f64 / count as f64)
        };
        let p = n.point(t);
        if !p.iter().all(|v| v.is_finite()) {
            return None;
        }
        pts.push(p);
    }
    (pts.len() >= 2).then_some(pts)
}

/// MEASURED `fillet.segment_near`: the segment nearest `p` (exact distance).
fn segment_near(segs: &[CurveData], p: P3) -> Option<usize> {
    let d: Vec<f64> = segs
        .iter()
        .map(|s| {
            s.nurbs().map_or(f64::INFINITY, |n: Nurbs<'_>| {
                search(&n, p, s.closed()).distance
            })
        })
        .collect();
    (0..d.len()).min_by(|&i, &j| d[i].total_cmp(&d[j]))
}
