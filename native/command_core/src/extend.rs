//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Extend`: lengthen curves at the end nearest the pick, to boundary curves or by a typed
//! length, or dynamically to a picked end. MEASURED from the retired `commands.py`
//! `ExtendCmd` and `extend.py` (research_preview_14 R5 Extend): "Select boundary objects or
//! enter extension length. Press Enter for dynamic extend"; picks accumulate until Enter, a
//! typed number sets the length; then "Select curve to extend" repeats until Enter. Enter with
//! no boundary enters dynamic extend: select a curve near an end, then pick the end of the
//! extension or type a length.
//!
//! Every object answer is followed by the host's exact NURBS form of that object
//! (`nc_session_feed_curve`; for a polycurve its first and last segments first, flagged
//! `CURVE_SEGMENT_*`, with the class hints `CURVE_KIND_*`). The step policy is
//! `narwhal_pure_core::extend_command`, the extension plan `narwhal_pure_core::extend`, the
//! boundary crossings `narwhal_pure_core::curvex`, and the arc is `ON_Arc::GetNurbForm`
//! exactly; nothing is sampled. The effect carries the exact output curves
//! (`nc_session_effect_curve`) and the host only rebuilds them, joins and replaces, in one
//! Undo record.

use crate::curve_input::{
    CurveData, CURVE_KIND_ARC, CURVE_KIND_POLYLINE, CURVE_SEGMENT_END, CURVE_SEGMENT_START,
};
use crate::curve_output::{
    OutputCurve, JOIN_JOINED, JOIN_MERGE, JOIN_NEW, KIND_LINE, KIND_NURBS, KIND_POLYLINE,
};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    strip, Context, Descriptor, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use crate::text;
use narwhal_pure_core::curve_extend::{END_END, END_START};
use narwhal_pure_core::curvex::{arc_nurbs, curve_curve_hits, NurbsView};
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::extend::{
    natural_style_for, plan_extend, ExtendEnd, ExtendError, ExtendInput, ExtendJoinMode,
    ExtendPlan, ExtendStyle, SegmentKind, EXTEND_JOIN_CURVE_THEN_EXT,
};
use narwhal_pure_core::extend_command as step;
use narwhal_pure_core::printwidths::py_repr_float;
use std::sync::{Arc, OnceLock};

const NAME: &str = "Extend";
pub const BOUNDARY_PROMPT: &str =
    "Select boundary objects or enter extension length. Press Enter for dynamic extend:";
pub const CURVE_PROMPT: &str = "Select curve to extend:";
pub const DYNAMIC_END_PROMPT: &str = "Pick the end of the extension or type a length:";
/// `ExtendCmd` passed no depth: `intersect.curve_curve`'s default.
const HIT_DEPTH: usize = 40;

/// `NcDivideState.role` as Extend reports it: waiting for an answer, or for the curve of the
/// object just named (`names[curve_count]`).
pub const ROLE_ANSWER: u32 = 0;
pub const ROLE_CURVES: u32 = 2;

pub fn descriptor() -> Arc<Descriptor> {
    static EXTEND: OnceLock<Arc<Descriptor>> = OnceLock::new();
    EXTEND
        .get_or_init(|| {
            let choice = |name: &str, choices: &[&str], default: &str| OptionSpec {
                name: name.into(),
                kind: OptionKind::Enum(choices.iter().map(|c| (*c).into()).collect()),
                default: Some(Value::Text(default.into())),
            };
            Arc::new(Descriptor {
                name: NAME.into(),
                steps: vec![
                    (BOUNDARY_PROMPT.into(), StepKind::Objects),
                    (CURVE_PROMPT.into(), StepKind::Objects),
                ],
                variable_points: false,
                options: vec![
                    choice("Type", &["Natural", "Line", "Arc", "Smooth"], "Natural"),
                    choice("Join", &["Merge", "Yes", "No"], "Merge"),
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

/// One fed object: its whole curve and, for a polycurve, its first and last segments.
#[derive(Clone, Debug, PartialEq)]
pub struct Fed {
    pub whole: CurveData,
    pub first: Option<CurveData>,
    pub last: Option<CurveData>,
}

/// One extended curve of an effect.
#[derive(Clone, Debug, PartialEq)]
pub struct Extended {
    pub name: String,
    pub length: f64,
    /// The source curve is removed (Join=Merge and Join=Yes).
    pub replace: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// `extended[index]`, completed with the host's display name.
    Done(usize),
    Text(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExtendRequest {
    /// The extended curves' names, one per entry of `extended`.
    pub names: Vec<String>,
    pub extended: Vec<Extended>,
    /// Output curves; `group` is the index into `extended`.
    pub curves: Vec<OutputCurve>,
    pub lines: Vec<Line>,
    pub style: String,
    pub join: String,
}

impl ExtendRequest {
    /// Per extended curve `[replace, length, 0]`.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        self.extended
            .iter()
            .map(|e| [if e.replace { 1.0 } else { 0.0 }, e.length, 0.0])
            .collect()
    }
}

/// MEASURED `ExtendCmd._extend_one` / `execute`: APPLIED text is the added objects' display
/// names, one line per extended curve.
pub fn applied_message(request: &ExtendRequest, text: &str) -> Option<String> {
    let shown: Vec<&str> = text.split('\n').collect();
    if shown.len() != request.extended.len() || shown.iter().any(|s| s.is_empty()) {
        return None;
    }
    let action = match request.join.as_str() {
        "Merge" => "input replaced",
        "Yes" => "joined",
        _ => "input kept",
    };
    let lines: Vec<String> = request
        .lines
        .iter()
        .map(|line| match line {
            Line::Done(i) => {
                let e = &request.extended[*i];
                format!(
                    "Extended {} by {} (Type={}, Join={}) -> {} ({action})",
                    e.name,
                    text::format_num(e.length),
                    request.style,
                    request.join,
                    shown[*i]
                )
            }
            Line::Text(t) => t.clone(),
        })
        .collect();
    Some(lines.join("\n"))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtendState {
    phase: u32,
    boundaries: Vec<Fed>,
    length: Option<f64>,
    targets: Vec<(Fed, Option<[f64; 3]>)>,
    dynamic: Option<(Fed, u8)>,
    /// The answer waiting for its object's curve: the name and the pick.
    asked: Option<(String, Option<[f64; 3]>)>,
    segments: Vec<CurveData>,
    tolerance: Option<f64>,
    /// The last live cursor (`set_preview_cursor`), for the dynamic preview only.
    cursor: Option<[f64; 3]>,
    result: Option<Result<ExtendRequest, String>>,
}

fn option_text(protocol: &Protocol, name: &str, default: &str) -> String {
    match protocol.option_value(name) {
        Some(Value::Text(t)) => t.clone(),
        _ => default.into(),
    }
}

fn style_of(name: &str) -> ExtendStyle {
    match name {
        "Line" => ExtendStyle::Line,
        "Arc" => ExtendStyle::Arc,
        "Smooth" => ExtendStyle::Smooth,
        _ => ExtendStyle::Natural,
    }
}

fn join_of(name: &str) -> ExtendJoinMode {
    match name {
        "Yes" => ExtendJoinMode::Yes,
        "No" => ExtendJoinMode::No,
        _ => ExtendJoinMode::Merge,
    }
}

impl ExtendState {
    pub fn role(&self) -> u32 {
        if self.asked.is_some() {
            ROLE_CURVES
        } else {
            ROLE_ANSWER
        }
    }

    /// The document's absolute tolerance (host, once, before the first answer).
    pub fn set_tolerance(&mut self, tol: f64) -> Result<(), Error> {
        if !tol.is_finite() || tol <= 0.0 {
            return Err(Error::Malformed);
        }
        self.tolerance = Some(tol);
        Ok(())
    }

    fn tol(&self) -> f64 {
        // MEASURED `units.document_tolerance`: 0.01 without a document.
        self.tolerance.unwrap_or(0.01)
    }

    /// MEASURED `ExtendCmd.prompt`.
    pub fn prompt(&self, protocol: &Protocol) -> Option<String> {
        if protocol.has_pending_option() {
            return None;
        }
        let label = match self.phase {
            step::PHASE_BOUNDARIES => BOUNDARY_PROMPT,
            step::PHASE_DYNAMIC_END => {
                return Some(protocol.prompt_with_base(Some(DYNAMIC_END_PROMPT)))
            }
            _ => CURVE_PROMPT,
        };
        let mut base = protocol.prompt_with_base(Some(label));
        if self.phase == step::PHASE_BOUNDARIES {
            return Some(base);
        }
        let mut extra = String::new();
        if let Some(length) = self.length {
            extra = format!("  ExtensionLength={}", text::format_num(length));
        }
        if !self.targets.is_empty() {
            let bare = &label[..label.len() - 1];
            base = base.replacen(bare, &format!("{bare}. Press Enter when done"), 1);
            extra.push_str("  Undo");
        }
        if !extra.is_empty() && base.ends_with(" ):") {
            base = format!("{}{extra} ):", &base[..base.len() - 3]);
        }
        Some(base)
    }

    pub fn names(&self) -> Vec<String> {
        self.asked.iter().map(|(n, _)| n.clone()).collect()
    }

    fn set_phase(&mut self, protocol: &mut Protocol, phase: u32) {
        self.phase = phase;
        if phase == step::PHASE_DYNAMIC_END {
            let mut steps = descriptor().steps.clone();
            steps.push((DYNAMIC_END_PROMPT.into(), StepKind::Distance));
            protocol.set_steps(steps);
        }
        protocol.step_index = [0, 1, 1, 2][phase as usize];
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        if self.asked.is_some() {
            return Err(Error::Unsupported);
        }
        let (line, cursor) = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{NAME} cancelled")))),
            Input::Enter => ("", None),
            Input::Text(t) => (t, None),
            Input::TextWithCursor(t, p) => (t, Some(p)),
            Input::Point(p) if self.phase == step::PHASE_DYNAMIC_END => {
                return Ok(self.dynamic_answer(protocol, "", Some(Ok(p))));
            }
            _ => return Err(Error::Unsupported),
        };
        let raw = strip(line);
        if protocol.has_pending_option() || (!raw.is_empty() && protocol.matches_option(raw, ctx)) {
            let (step, _event) = protocol.feed_text_with_option_event(line, ctx);
            return Ok(step);
        }
        if self.phase == step::PHASE_CURVES
            && raw.eq_ignore_ascii_case("undo")
            && !self.targets.is_empty()
        {
            self.targets.pop();
            return Ok(Step::stay(None));
        }
        let number = if raw.is_empty() {
            None
        } else {
            text::parse_number(raw, ctx.model_unit).ok()
        };
        if self.phase == step::PHASE_DYNAMIC_END {
            // MEASURED `ExtendCmd._feed`: not a number, so a point relative to the end.
            let point = (number.is_none() && !raw.is_empty()).then(|| {
                let base = self
                    .dynamic
                    .as_ref()
                    .and_then(|(fed, end)| end_point(fed, *end));
                text::parse_point(raw, &ctx.cplane, base, ctx.model_unit)
            });
            return Ok(self.dynamic_with_number(protocol, raw, number, point));
        }
        if raw.is_empty() || (self.phase == step::PHASE_BOUNDARIES && number.is_some()) {
            let mut facts = 0;
            if raw.is_empty() {
                facts |= step::IS_EMPTY;
            }
            let query = step::ExtendStep {
                phase: self.phase,
                facts: facts | if number.is_some() { step::IS_NUMBER } else { 0 },
                number: number.unwrap_or(0.0),
                boundaries: self.boundaries.len() as u32,
                curves: self.targets.len() as u32,
                ..Default::default()
            };
            return Ok(self.apply(protocol, &query, raw, raw, None));
        }
        self.asked = Some((raw.to_owned(), cursor));
        Ok(Step::stay(None))
    }

    fn dynamic_with_number(
        &mut self,
        protocol: &mut Protocol,
        raw: &str,
        number: Option<f64>,
        point: Option<Result<[f64; 3], String>>,
    ) -> Step {
        if let Some(n) = number {
            let (name, query) = self.dynamic_query(protocol, step::IS_NUMBER, None);
            let query = step::ExtendStep { number: n, ..query };
            return self.apply(protocol, &query, &name, raw, None);
        }
        self.dynamic_answer(protocol, raw, point)
    }

    /// The dynamic end: a point (typed or picked) or nothing.
    fn dynamic_answer(
        &mut self,
        protocol: &mut Protocol,
        raw: &str,
        point: Option<Result<[f64; 3], String>>,
    ) -> Step {
        let (detail, picked) = match point {
            Some(Ok(p)) => (String::new(), Some(p)),
            Some(Err(e)) => (e, None),
            None => (String::new(), None),
        };
        let facts = if raw.is_empty() && picked.is_none() {
            step::IS_EMPTY
        } else if picked.is_some() {
            step::IS_POINT
        } else {
            0
        };
        let (name, query) = self.dynamic_query(protocol, facts, picked);
        self.apply(protocol, &query, &name, raw, Some(detail))
    }

    fn dynamic_query(
        &self,
        protocol: &Protocol,
        facts: u32,
        point: Option<[f64; 3]>,
    ) -> (String, step::ExtendStep) {
        let Some((fed, end)) = &self.dynamic else {
            return (String::new(), step::ExtendStep::default());
        };
        let style = style_of(&option_text(protocol, "Type", "Natural"));
        let q = dynamic_step(fed, *end, self.phase, style, facts, point);
        (fed.whole.name.clone(), q)
    }

    /// One object's curve: the answer it belongs to is decided now.
    pub fn feed_curve(&mut self, protocol: &mut Protocol, curve: CurveData) -> Result<Step, Error> {
        let Some((name, pick)) = self.asked.clone() else {
            return Err(Error::Unsupported);
        };
        if curve.name != name {
            return Err(Error::Malformed);
        }
        if curve.flags & (CURVE_SEGMENT_START | CURVE_SEGMENT_END) != 0 {
            if self.segments.len() >= 2 {
                return Err(Error::Malformed);
            }
            self.segments.push(curve);
            return Ok(Step::stay(None));
        }
        let mut fed = Fed {
            whole: curve,
            first: None,
            last: None,
        };
        for seg in self.segments.drain(..) {
            if seg.flags & CURVE_SEGMENT_START != 0 {
                fed.first = Some(seg);
            } else {
                fed.last = Some(seg);
            }
        }
        self.asked = None;
        let mut facts = 0;
        if fed.whole.exists() {
            facts |= step::HAS_OBJECT;
        }
        if fed.whole.is_curve() {
            facts |= step::OBJECT_IS_CURVE;
            if fed.whole.closed() {
                facts |= step::CURVE_IS_CLOSED;
            }
        }
        let query = step::ExtendStep {
            phase: self.phase,
            facts,
            boundaries: self.boundaries.len() as u32,
            curves: self.targets.len() as u32,
            ..Default::default()
        };
        Ok(self.apply_fed(protocol, &query, fed, pick))
    }

    fn apply_fed(
        &mut self,
        protocol: &mut Protocol,
        query: &step::ExtendStep,
        fed: Fed,
        pick: Option<[f64; 3]>,
    ) -> Step {
        let name = fed.whole.name.clone();
        let Some(reply) = step::extend_step(query) else {
            return Step::finish(Some(format!("{NAME} cancelled")));
        };
        match reply.action {
            step::ACTION_ADD_BOUNDARY => self.boundaries.push(fed),
            step::ACTION_ADD_CURVE => self.targets.push((fed, pick)),
            step::ACTION_SET_TARGET => {
                let end = nearest_end_of(&fed, pick);
                self.dynamic = Some((fed, end));
            }
            _ => {}
        }
        self.finish_reply(protocol, reply, &name, &name, None)
    }

    fn apply(
        &mut self,
        protocol: &mut Protocol,
        query: &step::ExtendStep,
        name: &str,
        raw: &str,
        detail: Option<String>,
    ) -> Step {
        let Some(reply) = step::extend_step(query) else {
            return Step::finish(Some(format!("{NAME} cancelled")));
        };
        if reply.action == step::ACTION_SET_LENGTH {
            self.length = Some(reply.length);
        }
        self.finish_reply(protocol, reply, name, raw, detail)
    }

    fn finish_reply(
        &mut self,
        protocol: &mut Protocol,
        reply: step::ExtendReply,
        name: &str,
        raw: &str,
        detail: Option<String>,
    ) -> Step {
        let message = match step::message(reply.message) {
            "" => None,
            m => Some(
                m.replace("{name}", &text::repr(name))
                    .replace("{answer}", &text::repr(raw))
                    .replace("{detail}", detail.as_deref().unwrap_or("")),
            ),
        };
        match reply.action {
            step::ACTION_RUN => {
                self.result = Some(self.run(protocol));
                return Step::execute();
            }
            step::ACTION_EXTEND => {
                let (fed, end) = self.dynamic.clone().expect("EXTEND needs a target");
                self.result = Some(self.single(protocol, &fed, end, reply.length));
                return Step::execute();
            }
            step::ACTION_FINISH => return Step::finish(message),
            _ => {}
        }
        self.set_phase(protocol, reply.phase);
        Step::stay(message)
    }

    /// The live cursor of the dynamic end (display only; never an answer).
    pub fn set_preview_cursor(&mut self, cursor: [f64; 3]) -> Result<(), Error> {
        if cursor.iter().any(|v| !v.is_finite()) {
            return Err(Error::Malformed);
        }
        self.cursor = Some(cursor);
        Ok(())
    }

    /// MEASURED `ExtendCmd.preview_curves`: while the dynamic end is asked for, the extension
    /// the cursor would make, as Join=No builds it; nothing when that pick would be refused.
    pub fn preview_curves(&self, protocol: &Protocol) -> Vec<OutputCurve> {
        let (Some(cursor), Some((fed, end))) = (self.cursor, &self.dynamic) else {
            return Vec::new();
        };
        if self.phase != step::PHASE_DYNAMIC_END {
            return Vec::new();
        }
        let style = style_of(&option_text(protocol, "Type", "Natural"));
        dynamic_preview(fed, *end, style, cursor, self.tol())
    }

    /// The effect, or why nothing changes (no effect, no Undo).
    pub fn payload(&self) -> Result<Payload, String> {
        match &self.result {
            Some(Ok(request)) => Ok(Payload::CreateExtend(request.clone())),
            Some(Err(why)) => Err(why.clone()),
            None => Err(format!("{NAME}: nothing was extended")),
        }
    }

    fn request(&self, protocol: &Protocol) -> ExtendRequest {
        ExtendRequest {
            names: Vec::new(),
            extended: Vec::new(),
            curves: Vec::new(),
            lines: Vec::new(),
            style: option_text(protocol, "Type", "Natural"),
            join: option_text(protocol, "Join", "Merge"),
        }
    }

    fn finish_request(request: ExtendRequest) -> Result<ExtendRequest, String> {
        if request.extended.is_empty() {
            let lines: Vec<String> = request
                .lines
                .into_iter()
                .filter_map(|l| match l {
                    Line::Text(t) => Some(t),
                    Line::Done(_) => None,
                })
                .collect();
            return Err(if lines.is_empty() {
                format!("{NAME}: nothing was extended")
            } else {
                lines.join("\n")
            });
        }
        Ok(request)
    }

    fn single(
        &self,
        protocol: &Protocol,
        fed: &Fed,
        end: u8,
        length: f64,
    ) -> Result<ExtendRequest, String> {
        let mut request = self.request(protocol);
        push_one(&mut request, fed, end, length, self.tol());
        Self::finish_request(request)
    }

    /// MEASURED `ExtendCmd.execute`: each curve at the end nearest its pick, by the typed
    /// length or to the nearest boundary crossing; a refusal names the curve and the others
    /// still extend.
    fn run(&self, protocol: &Protocol) -> Result<ExtendRequest, String> {
        let mut request = self.request(protocol);
        let style = style_of(&request.style);
        for (fed, pick) in &self.targets {
            let name = &fed.whole.name;
            if !fed.whole.is_curve() {
                request.lines.push(Line::Text(format!(
                    "{NAME}: {} is not a curve (extending a point, surface or edge is not \
                     implemented yet)",
                    text::repr(name)
                )));
                continue;
            }
            let end = nearest_end_of(fed, *pick);
            let length = match self.length {
                Some(l) => l,
                None => match length_to_boundary(fed, end, style, &self.boundaries, self.tol()) {
                    Ok(l) => l,
                    Err(e) => {
                        request
                            .lines
                            .push(Line::Text(format!("{NAME}: {name}: {e}")));
                        continue;
                    }
                },
            };
            push_one(&mut request, fed, end, length, self.tol());
        }
        Self::finish_request(request)
    }
}

/// MEASURED `extend.command_step`: one dynamic-end answer's facts. The Type option goes with
/// it (a picked end is projected on the line or the circle of that style).
fn dynamic_step(
    fed: &Fed,
    end: u8,
    phase: u32,
    style: ExtendStyle,
    facts: u32,
    point: Option<[f64; 3]>,
) -> step::ExtendStep {
    let mut q = step::ExtendStep {
        phase,
        facts: facts | step::HAS_OBJECT,
        style: style.code(),
        end: u32::from(end),
        ..Default::default()
    };
    if fed.whole.is_curve() {
        q.facts |= step::OBJECT_IS_CURVE;
        if fed.whole.closed() {
            q.facts |= step::CURVE_IS_CLOSED;
        }
    }
    if let (Some(p), true) = (point, fed.whole.is_curve()) {
        q.point = p;
        if let Some(info) = EndInfo::read(fed, end) {
            q.end_kind = info.seg_kind as u32;
            q.end_point = info.point;
            q.tangent = info.raw_tangent;
            q.facts |= step::HAS_TANGENT;
            if let Some(arc) = info.seg_arc {
                q.facts |= step::HAS_ARC;
                q.arc_center = arc.center;
                q.arc_radius = arc.radius;
                q.arc_angles = [0.0, arc.angle];
            }
        }
    }
    q
}

/// The extension a cursor at `cursor` would make at the dynamic end, built as Join=No
/// (`ExtendCmd.preview_curves`); empty when that pick would be refused.
fn dynamic_preview(
    fed: &Fed,
    end: u8,
    style: ExtendStyle,
    cursor: [f64; 3],
    tol: f64,
) -> Vec<OutputCurve> {
    let query = dynamic_step(
        fed,
        end,
        step::PHASE_DYNAMIC_END,
        style,
        step::IS_POINT,
        Some(cursor),
    );
    match step::extend_step(&query) {
        Some(reply) if reply.action == step::ACTION_EXTEND => {
            extend_curve(fed, end, reply.length, style, ExtendJoinMode::No, tol, 0)
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// `ExtendCmd._extend_one`: the exact outputs, or the refusal line.
fn push_one(request: &mut ExtendRequest, fed: &Fed, end: u8, length: f64, tol: f64) {
    let style = style_of(&request.style);
    let join = join_of(&request.join);
    let group = request.extended.len() as u32;
    match extend_curve(fed, end, length, style, join, tol, group) {
        Ok(curves) => {
            request.lines.push(Line::Done(request.extended.len()));
            request.names.push(fed.whole.name.clone());
            request.extended.push(Extended {
                name: fed.whole.name.clone(),
                length,
                replace: join != ExtendJoinMode::No,
            });
            request.curves.extend(curves);
        }
        Err(e) => request.lines.push(Line::Text(e)),
    }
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

fn unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let n = dot(v, v).sqrt();
    (n.is_finite() && n > 0.0).then(|| [v[0] / n, v[1] / n, v[2] / n])
}

fn ends(curve: &CurveData) -> Option<([f64; 3], [f64; 3])> {
    let n = curve.nurbs()?;
    let (t0, t1) = n.domain();
    Some((n.point(t0), n.point(t1)))
}

fn end_point(fed: &Fed, end: u8) -> Option<[f64; 3]> {
    let (a, b) = ends(&fed.whole)?;
    Some(if end == END_START { a } else { b })
}

/// `ExtendCmd._nearest_end`: the end nearest the pick; End without a pick.
fn nearest_end_of(fed: &Fed, pick: Option<[f64; 3]>) -> u8 {
    match (pick, ends(&fed.whole)) {
        (Some(p), Some((a, b))) => step::nearest_end(a, b, p),
        _ => END_END,
    }
}

/// `TryGetArc()` read from the exact data: the circle through the start, middle and end,
/// the plane's X axis toward the start and the angle interval `[0, angle]`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ArcFit {
    center: [f64; 3],
    xaxis: [f64; 3],
    yaxis: [f64; 3],
    radius: f64,
    angle: f64,
}

impl ArcFit {
    fn read(curve: &CurveData) -> Option<Self> {
        if curve.flags & CURVE_KIND_ARC == 0 {
            return None;
        }
        let n = curve.nurbs()?;
        let (t0, t1) = n.domain();
        let [a, ta] = n.point_and_tangent(t0);
        let m = n.point(0.5 * (t0 + t1));
        let b = n.point(t1);
        // Circumcentre of a, m and the end (or of a and m and the point opposite for a circle).
        let (u, v) = (
            sub(m, a),
            sub(
                if curve.closed() {
                    n.point(t0 + 0.25 * (t1 - t0))
                } else {
                    b
                },
                a,
            ),
        );
        let w = cross(u, v);
        let ww = dot(w, w);
        if ww.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
            return None;
        }
        let k = cross(w, u);
        let l = cross(v, w);
        let s = |x: [f64; 3], f: f64| [x[0] * f, x[1] * f, x[2] * f];
        let off = s(
            [
                k[0] * dot(v, v) + l[0] * dot(u, u),
                k[1] * dot(v, v) + l[1] * dot(u, u),
                k[2] * dot(v, v) + l[2] * dot(u, u),
            ],
            0.5 / ww,
        );
        let center = [a[0] + off[0], a[1] + off[1], a[2] + off[2]];
        let radial = sub(a, center);
        let radius = dot(radial, radial).sqrt();
        let xaxis = unit(radial)?;
        let zaxis = unit(cross(xaxis, ta))?;
        let yaxis = cross(zaxis, xaxis);
        let angle = if curve.closed() {
            std::f64::consts::TAU
        } else {
            let e = sub(b, center);
            let t = dot(e, yaxis).datan2(dot(e, xaxis));
            if t <= 0.0 {
                t + std::f64::consts::TAU
            } else {
                t
            }
        };
        Some(Self {
            center,
            xaxis,
            yaxis,
            radius,
            angle,
        })
    }

    fn normal(&self) -> [f64; 3] {
        cross(self.xaxis, self.yaxis)
    }

    fn params(&self) -> (f64, f64, f64) {
        (self.radius, 0.0, self.angle)
    }
}

/// `extend._polyline_verts`: the vertices of a line or polyline (degree 1: the control
/// points; otherwise the points at the distinct knots).
fn polyline(curve: &CurveData) -> Option<Vec<[f64; 3]>> {
    if curve.flags & CURVE_KIND_POLYLINE == 0 {
        return None;
    }
    let n = curve.nurbs()?;
    if curve.degree == 1 && !curve.rational {
        return Some(
            curve
                .cvs
                .chunks_exact(4)
                .map(|c| [c[0], c[1], c[2]])
                .collect(),
        );
    }
    let (t0, t1) = n.domain();
    let mut out: Vec<[f64; 3]> = Vec::new();
    let mut last = f64::NAN;
    for &k in &curve.knots {
        if k >= t0 && k <= t1 && k != last {
            out.push(n.point(k));
            last = k;
        }
    }
    (out.len() >= 2).then_some(out)
}

/// What `extend.extend_curve` read from the curve at one end.
struct EndInfo<'a> {
    seg: &'a CurveData,
    seg_kind: SegmentKind,
    seg_arc: Option<ArcFit>,
    point: [f64; 3],
    /// The curve's own tangent at that end (unit).
    raw_tangent: [f64; 3],
}

impl<'a> EndInfo<'a> {
    fn read(fed: &'a Fed, end: u8) -> Option<Self> {
        let seg = if end == END_START {
            fed.first.as_ref()
        } else {
            fed.last.as_ref()
        }
        .unwrap_or(&fed.whole);
        let seg_kind = if polyline(seg).is_some() {
            SegmentKind::Polyline
        } else if seg.flags & CURVE_KIND_ARC != 0 {
            SegmentKind::Arc
        } else {
            SegmentKind::Other
        };
        let n = fed.whole.nurbs()?;
        let (t0, t1) = n.domain();
        let [point, d] = n.point_and_tangent(if end == END_START { t0 } else { t1 });
        Some(Self {
            seg,
            seg_kind,
            seg_arc: ArcFit::read(seg),
            point,
            raw_tangent: unit(d)?,
        })
    }
}

/// `extend_curve`'s refusals, worded as `native_extend._raise_plan_error`.
fn plan_error(e: ExtendError, end: u8, length: f64, arc: Option<(f64, f64, f64)>) -> String {
    match e {
        ExtendError::NonPositiveLength => format!(
            "Extend needs a positive length; got {}. the reference CAD application asks you to \
             \"type a length\" or pick the end of the extension, and neither can be zero or \
             negative",
            py_repr_float(length)
        ),
        ExtendError::ClosedCurve => "a closed curve has no end to extend. the reference CAD \
             application's Extend asks you to \"Select a curve ... near the end\"; a closed curve \
             has none. Split it first if you meant to open it -- this will not open it for you"
            .into(),
        ExtendError::SmoothUnimplemented => step::message(step::MSG_SMOOTH).into(),
        ExtendError::ArcNonArcEnd => step::message(step::MSG_ARC_NEEDS_ARC).into(),
        ExtendError::ZeroLengthEndSegment => "the polyline's end segment has zero length, so it \
             has no direction to extend along"
            .into(),
        ExtendError::ZeroTangent => format!(
            "the curve has no tangent at its {}",
            if end == END_START { "start" } else { "end" }
        ),
        ExtendError::NonPositiveRadius => format!(
            "the arc has a non-positive radius ({})",
            py_repr_float(arc.map_or(0.0, |a| a.0))
        ),
        ExtendError::ArcFullTurn => match arc {
            Some((radius, a0, a1)) => {
                let span = (a1 - a0).abs();
                let delta = if radius > 0.0 {
                    length / radius
                } else {
                    f64::INFINITY
                };
                format!(
                    "extending this arc by {} adds {:.3} degrees to a {:.3}-degree arc of radius \
                     {}, giving {:.3} degrees -- a full turn or more. That is a circle or a \
                     self-overlapping arc, not an extension; the reference CAD application's \
                     help does not say what it does here, so this is refused rather than \
                     silently clamped",
                    py_repr_float(length),
                    delta.to_degrees(),
                    span.to_degrees(),
                    py_repr_float(radius),
                    (span + delta).to_degrees()
                )
            }
            None => "arc extension would reach or exceed a full turn".into(),
        },
        _ => format!("Extend could not plan this extension ({})", e.code()),
    }
}

fn line_curve(kind: u32, join: u32, group: u32, points: &[[f64; 3]]) -> Option<OutputCurve> {
    let mut knots = Vec::with_capacity(points.len());
    let mut t = 0.0;
    knots.push(t);
    for pair in points.windows(2) {
        let d = sub(pair[1], pair[0]);
        t += if kind == KIND_LINE {
            dot(d, d).sqrt()
        } else {
            1.0
        };
        knots.push(t);
    }
    let cvs: Vec<f64> = points
        .iter()
        .flat_map(|p| [p[0], p[1], p[2], 1.0])
        .collect();
    OutputCurve::new(kind, join, group, 1, false, &knots, &cvs).ok()
}

/// `extend._build_oriented_arc`: the arc of `fit` over `[lo, hi]`, reversed when its kept
/// end is the other one.
fn oriented_arc(
    fit: &ArcFit,
    lo: f64,
    hi: f64,
    keep_pt: [f64; 3],
    keep_end: ExtendEnd,
    tol: f64,
    what: &str,
) -> Result<(Vec<f64>, Vec<f64>), String> {
    let (mut knots, mut cvs) = arc_nurbs(fit.center, fit.xaxis, fit.yaxis, fit.radius, (lo, hi))
        .ok_or_else(|| format!("could not build the {what}"))?;
    let at = |c: &[f64]| [c[0] / c[3], c[1] / c[3], c[2] / c[3]];
    let first = at(&cvs[..4]);
    let last = at(&cvs[cvs.len() - 4..]);
    let (orig, rev, label) = if keep_end == ExtendEnd::Start {
        (first, last, "start")
    } else {
        (last, first, "end")
    };
    let reverse = narwhal_pure_core::extend::check_orient(keep_pt, orig, rev, tol)
        .map_err(|_| format!("the {what} does not meet the curve's {label}"))?;
    if reverse {
        let rows: Vec<&[f64]> = cvs.chunks_exact(4).rev().collect();
        cvs = rows.concat();
        knots = knots.iter().rev().map(|k| -k).collect();
    }
    Ok((knots, cvs))
}

/// `extend.extend_curve` on the fed data: the output curves of one extension, `group` on all.
fn extend_curve(
    fed: &Fed,
    end: u8,
    length: f64,
    style: ExtendStyle,
    join: ExtendJoinMode,
    tol: f64,
    group: u32,
) -> Result<Vec<OutputCurve>, String> {
    let which = if end == END_START {
        ExtendEnd::Start
    } else {
        ExtendEnd::End
    };
    let info = EndInfo::read(fed, end).ok_or_else(|| "the curve has no NURBS form".to_owned())?;
    let whole_poly = polyline(&fed.whole);
    let flat: Option<Vec<f64>> = whole_poly
        .as_ref()
        .map(|v| v.iter().flatten().copied().collect());
    let whole_arc = ArcFit::read(&fed.whole);
    let seg_is_whole = std::ptr::eq(info.seg, &fed.whole);
    let seg_arc = if seg_is_whole {
        whole_arc
    } else {
        info.seg_arc
    };
    let input = ExtendInput {
        end: which,
        style,
        join_mode: join,
        length,
        is_closed: fed.whole.closed(),
        end_seg_kind: info.seg_kind,
        whole_polyline: flat.as_deref(),
        end_point_and_tangent: Some((info.point, info.raw_tangent)),
        whole_arc: whole_arc.map(|a| a.params()),
        end_arc: seg_arc.map(|a| a.params()),
    };
    let arc_info = whole_arc.or(seg_arc).map(|a| a.params());
    let plan = plan_extend(&input).map_err(|e| plan_error(e, end, length, arc_info))?;
    let joined = |ext: OutputCurve, order: u32| {
        let src = OutputCurve::source(group);
        if order == EXTEND_JOIN_CURVE_THEN_EXT {
            vec![src, ext]
        } else {
            vec![ext, src]
        }
    };
    let bad = || "the extension is not a valid curve".to_owned();
    let arc_out = |join_kind: u32, knots: Vec<f64>, cvs: Vec<f64>| {
        OutputCurve::new(KIND_NURBS, join_kind, group, 2, true, &knots, &cvs).map_err(|_| bad())
    };
    Ok(match plan {
        ExtendPlan::MergeLine { p0, p1 } => {
            vec![line_curve(KIND_LINE, JOIN_MERGE, group, &[p0, p1]).ok_or_else(bad)?]
        }
        ExtendPlan::MergePolyline { points } => {
            vec![line_curve(KIND_POLYLINE, JOIN_MERGE, group, &points).ok_or_else(bad)?]
        }
        ExtendPlan::ExtLine { p0, p1 } => {
            vec![line_curve(KIND_LINE, JOIN_NEW, group, &[p0, p1]).ok_or_else(bad)?]
        }
        ExtendPlan::JoinLine { p0, p1, join_order } => joined(
            line_curve(KIND_LINE, JOIN_JOINED, group, &[p0, p1]).ok_or_else(bad)?,
            join_order,
        ),
        ExtendPlan::MergeArc { lo, hi, keep_end } => {
            let fit = whole_arc.ok_or_else(bad)?;
            let (a, b) = ends(&fed.whole).ok_or_else(bad)?;
            let keep = if keep_end == ExtendEnd::Start { a } else { b };
            let (k, c) = oriented_arc(&fit, lo, hi, keep, keep_end, tol, "widened arc")?;
            vec![arc_out(JOIN_MERGE, k, c)?]
        }
        ExtendPlan::ExtArc { lo, hi, keep_end } => {
            let (fit, keep) =
                continuation_source(fed, &info, whole_arc, seg_arc, which).ok_or_else(bad)?;
            let (k, c) = oriented_arc(&fit, lo, hi, keep, keep_end, tol, "continuation arc")?;
            vec![arc_out(JOIN_NEW, k, c)?]
        }
        ExtendPlan::JoinArc {
            lo,
            hi,
            keep_end,
            join_order,
        } => {
            let (fit, keep) =
                continuation_source(fed, &info, whole_arc, seg_arc, which).ok_or_else(bad)?;
            let (k, c) = oriented_arc(&fit, lo, hi, keep, keep_end, tol, "continuation arc")?;
            joined(arc_out(JOIN_JOINED, k, c)?, join_order)
        }
    })
}

/// `_build_oriented_arc`'s source for a continuation: the whole curve's arc when it is one,
/// else the end segment's, and that curve's point at the extended end.
fn continuation_source(
    fed: &Fed,
    info: &EndInfo<'_>,
    whole_arc: Option<ArcFit>,
    seg_arc: Option<ArcFit>,
    which: ExtendEnd,
) -> Option<(ArcFit, [f64; 3])> {
    let (fit, anchor) = match whole_arc {
        Some(a) => (a, &fed.whole),
        None => (seg_arc?, info.seg),
    };
    let (a, b) = ends(anchor)?;
    Some((fit, if which == ExtendEnd::End { b } else { a }))
}

/// A full circle of `fit`'s radius on its plane (`Circle(r).ToNurbsCurve()` moved there):
/// `(knots, homogeneous control points)`.
fn circle_nurbs(fit: &ArcFit) -> (Vec<f64>, Vec<f64>) {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let r = fit.radius;
    let mut cvs = Vec::with_capacity(36);
    for i in 0..9 {
        let (c, s) = [
            (1.0, 0.0),
            (1.0, 1.0),
            (0.0, 1.0),
            (-1.0, 1.0),
            (-1.0, 0.0),
            (-1.0, -1.0),
            (0.0, -1.0),
            (1.0, -1.0),
            (1.0, 0.0),
        ][i];
        let weight = if i % 2 == 1 { w } else { 1.0 };
        let p: [f64; 3] =
            std::array::from_fn(|k| fit.center[k] + r * (c * fit.xaxis[k] + s * fit.yaxis[k]));
        cvs.extend([p[0] * weight, p[1] * weight, p[2] * weight, weight]);
    }
    let q = std::f64::consts::FRAC_PI_2 * r;
    let knots = vec![
        0.0,
        0.0,
        q,
        q,
        2.0 * q,
        2.0 * q,
        3.0 * q,
        3.0 * q,
        4.0 * q,
        4.0 * q,
    ];
    (knots, cvs)
}

/// The extension length that puts the end on a crossing point.
type Measure = Box<dyn Fn([f64; 3]) -> f64>;

/// MEASURED `ExtendCmd._length_to_boundary`: the extension is the exact tangent line (Line)
/// or the end arc's whole circle (Arc), long enough to reach every boundary; the length is
/// the distance (or `r * angle` the way the arc runs) to the nearest crossing beyond `tol`.
fn length_to_boundary(
    fed: &Fed,
    end: u8,
    style: ExtendStyle,
    boundaries: &[Fed],
    tol: f64,
) -> Result<f64, String> {
    let bad = || "the curve has no NURBS form".to_owned();
    let (s, e) = ends(&fed.whole).ok_or_else(bad)?;
    let mut pts = vec![s, e];
    for b in boundaries {
        if !b.whole.is_curve() {
            return Err(format!(
                "{} is not a curve -- extending to surface boundaries is not implemented yet",
                text::repr(&b.whole.name)
            ));
        }
        let (a, z) = ends(&b.whole).ok_or_else(bad)?;
        pts.extend([a, z]);
    }
    let mut span: f64 = 0.0;
    for p in &pts {
        for q in &pts {
            span = span.max(text::dist(*p, *q));
        }
    }
    let big = 4.0 * span + 1.0;
    let info = EndInfo::read(fed, end).ok_or_else(bad)?;
    let kind = match style {
        ExtendStyle::Line | ExtendStyle::Arc => style,
        _ => natural_style_for(info.seg_kind),
    };
    if kind == ExtendStyle::Smooth {
        // The plan's own refusal wording (a closed curve is refused first).
        let input = ExtendInput {
            end: if end == END_START {
                ExtendEnd::Start
            } else {
                ExtendEnd::End
            },
            style,
            join_mode: ExtendJoinMode::Merge,
            length: 1.0,
            is_closed: fed.whole.closed(),
            end_seg_kind: info.seg_kind,
            whole_polyline: None,
            end_point_and_tangent: None,
            whole_arc: None,
            end_arc: None,
        };
        if let Err(e) = plan_extend(&input) {
            return Err(plan_error(e, end, 1.0, None));
        }
    }
    let origin = info.point;
    let out = if end == END_START {
        info.raw_tangent.map(|v| -v)
    } else {
        info.raw_tangent
    };
    let (knots, cvs, measure): (Vec<f64>, Vec<f64>, Measure) = if kind == ExtendStyle::Line {
        let far: [f64; 3] = std::array::from_fn(|i| origin[i] + out[i] * big);
        (
            vec![0.0, text::dist(origin, far)],
            vec![
                origin[0], origin[1], origin[2], 1.0, far[0], far[1], far[2], 1.0,
            ],
            Box::new(move |x| text::dist(origin, x)),
        )
    } else {
        let arc = info
            .seg_arc
            .ok_or_else(|| "Type=Arc needs the end being extended to be an arc".to_owned())?;
        let (center, normal, r) = (arc.center, arc.normal(), arc.radius);
        let radial = sub(origin, center);
        let sense = if dot(cross(normal, radial), out) > 0.0 {
            1.0
        } else {
            -1.0
        };
        let (k, c) = circle_nurbs(&arc);
        (
            k,
            c,
            Box::new(move |x| {
                let v = sub(x, center);
                let ang = dot(normal, cross(radial, v)).datan2(dot(radial, v)) * sense;
                r * ang.rem_euclid(std::f64::consts::TAU)
            }),
        )
    };
    let probe = NurbsView {
        order: if kind == ExtendStyle::Line { 2 } else { 3 },
        knots: &knots,
        cvs: &cvs,
        rational: kind != ExtendStyle::Line,
    };
    let mut best: Option<f64> = None;
    for b in boundaries {
        let w = &b.whole;
        let view = NurbsView {
            order: w.degree + 1,
            knots: &w.knots,
            cvs: &w.cvs,
            rational: w.rational,
        };
        let hits = curve_curve_hits(probe, view, tol, HIT_DEPTH)
            .ok_or_else(|| format!("{} could not be intersected", text::repr(&w.name)))?;
        for hit in hits {
            let length = measure(hit.point);
            if length <= tol {
                continue;
            }
            if best.is_none_or(|b| length < b) {
                best = Some(length);
            }
        }
    }
    best.ok_or_else(|| "the curve does not reach any boundary".to_owned())
}

#[cfg(test)]
#[allow(clippy::approx_constant)] // generated MEASURED data
mod oracle_data;
#[cfg(test)]
#[allow(clippy::type_complexity)]
mod parity;
#[cfg(test)]
#[allow(clippy::approx_constant)] // generated MEASURED data
mod preview_oracle;
