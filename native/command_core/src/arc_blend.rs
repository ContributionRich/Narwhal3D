//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ArcBlend`: a two-arc blend between two curve ends. NEW in the native host: no other
//! ArcBlend path exists here, so this session owns the whole command.
//!
//! MEASURED (the reference app's help page `commands/arcblend.htm`, read 2026-12-19; the
//! project spec sheet `specs/ArcBlend.md`): the command "creates a blend curve consisting of
//! two arcs between two curves with adjustable endpoints and bulge"; `RadiusDifference`
//! "makes it possible to draw an S-shaped blend where the difference of the two radii is
//! specified. If the difference is positive the first radius will be bigger than second, and
//! if negative the first radius will be smaller"; typing zero "automatically pick[s] a ratio
//! that makes the arc radii the same when possible and as close to being the same as
//! possible otherwise"; `AlternateSolution` "offers the longer solution when more than one
//! arc fills the requirements"; `Trim` "trims the input curves to the resulting curve";
//! `Join` "joins the resulting curves"; `SubCrv` "select[s] part of a curve as input". The
//! page carries a "History enabled" badge.
//!
//! OURS (the page documents no solver, no defaults and no layouts; everything below is our
//! construction, also flagged in `narwhal_pure_core::arc_blend`): the exact solver is
//! `narwhal_pure_core::arc_blend` -- two circular arcs, G1 with the inputs and with each
//! other, published as exact rational degree-2 NURBS (never a polygon). The default tangent
//! extent is a quarter of the shorter input's length; the blended end is the pick's nearest
//! end (a click) or, with no picks, the closest pair of ends; Trim defaults to Yes (the
//! page documents no default; Fillet's measured default is Yes). Layouts: Trim=Yes replaces
//! each input with its kept piece and adds the arcs as new objects; Join=Yes makes the arcs
//! one object, and with Trim=Yes the whole chain one object replacing the first input. The
//! adjust step ("Radius difference") re-solves for a typed value and commits it on Enter,
//! mirroring the page's interactive adjust steps.
//!
//! Prompt flow: select two curves (each with a `SubCrv` option), feed both curves' exact
//! NURBS forms via `nc_session_feed_curve`, solve once, then the adjust step re-solves for
//! a typed radius difference until Enter creates the blend as ONE effect.

use crate::curve_input::CurveData;
use crate::curve_output::{OutputCurve, JOIN_JOINED, KIND_ARC, KIND_LINE, KIND_NURBS, KIND_POLYLINE};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    strip, Arg, Context, Descriptor, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind,
    Value,
};
use crate::text;
use narwhal_pure_core::arc_blend as solver;
use narwhal_pure_core::arc_blend::{
   ArcGeom, BlendEnd, BlendError, DEFAULT_EXTENT_FRACTION,
};
use narwhal_pure_core::arclength::ArcLengthTable;
use narwhal_pure_core::curvex::arc_nurbs;
use narwhal_pure_core::nurbs_trim::trimmed;
use std::sync::{Arc, OnceLock};

pub use crate::fillet::{DELETE, KEEP, REPLACE};

pub const NAME: &str = "ArcBlend";

/// An object step: the first / second curve is chosen (a typed name, a selection, or a
/// click that also gives the pick point).
pub const ROLE_FIRST: u32 = 0;
pub const ROLE_SECOND: u32 = 1;
/// Both names are chosen: feed them (in order) with `nc_session_feed_curve`.
pub const ROLE_CURVES: u32 = 2;
/// The host's `SubCrv` picker is running: feed the sub-curve's name when it finishes,
/// Enter when aborted.
pub const ROLE_SUBCRV: u32 = 3;
/// The blend is planned: a typed number re-solves it, Enter creates it.
pub const ROLE_ADJUST: u32 = 4;

/// `ArcBlendSnapshot.flags`.
pub const AB_SUBCRV_ACTIVE: u32 = 1;
pub const AB_SUBCRV_FIRST: u32 = 2;
pub const AB_SUBCRV_SECOND: u32 = 4;
pub const AB_PLANNED: u32 = 8;

/// Effect row 0 flag: group 2 is a new object (the first blend arc, or the joined arcs).
pub const ADD_BLEND: u32 = 1;
/// Effect row 0 flag: group 3 is a new object (the second blend arc).
pub const ADD_BLEND2: u32 = 2;

/// OURS: chain-coincidence slack for the joined layout (the pieces meet the arcs at the
/// solver's own tangent points, so this only ever catches a real defect).
const CHAIN_TOL: f64 = 1e-6;

type P3 = [f64; 3];

/// Which end of an input curve the blend touches (OURS: the end-selection rule).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Start,
    End,
}

/// One arc blend's document change.
#[derive(Clone, Debug, PartialEq)]
pub struct ArcBlendRequest {
    /// The first and second curve, in selection order.
    pub names: Vec<String>,
    /// What happens to each name ([`KEEP`], [`REPLACE`], [`DELETE`]).
    pub actions: [u32; 2],
    /// Row 0 flags ([`ADD_BLEND`], [`ADD_BLEND2`]).
    pub flags: u32,
    /// Group 0/1 replace `names[0]`/`names[1]`; group 2/3 are the new arcs (or joined
    /// chains), in order.
    pub curves: Vec<OutputCurve>,
    /// OURS rebuild inputs (the page's "History enabled" badge is MEASURED; these are
    /// what a deterministic rebuild of the same blend needs): the radius difference the
    /// solve used (0 = the page's type-zero auto mode), `AlternateSolution`, the tangent
    /// extent of each end, and which end of each input was blended.
    pub delta: f64,
    pub alternate: bool,
    pub extents: [f64; 2],
    pub ends: [End; 2],
    /// The message before ` -> <name>` and the text after it.
    pub head: String,
    pub tail: String,
}

impl ArcBlendRequest {
    pub fn rows(&self) -> Vec<[f64; 3]> {
        vec![[
            f64::from(self.actions[0]),
            f64::from(self.actions[1]),
            f64::from(self.flags),
        ]]
    }
}

/// APPLIED text = the display name the message shows (the first blend object).
pub fn applied_message(request: &ArcBlendRequest, text: &str) -> Option<String> {
    (!text.is_empty() && !text.contains('\n'))
        .then(|| format!("{} -> {text}{}", request.head, request.tail))
}

/// Read-only snapshot of live `ArcBlend` session state.
#[derive(Clone, Debug, PartialEq)]
pub struct ArcBlendSnapshot {
    pub step_index: usize,
    pub step_count: usize,
    pub role: u32,
    pub flags: u32,
    pub curve_count: usize,
    pub names: Vec<String>,
}

pub fn descriptor() -> Arc<Descriptor> {
    static D: OnceLock<Arc<Descriptor>> = OnceLock::new();
    D.get_or_init(|| {
        Arc::new(Descriptor {
            name: NAME.into(),
            steps: vec![
                (
                    "Select the first curve near the end you want to blend:".into(),
                    StepKind::Objects,
                ),
                (
                    "Select the second curve near the end you want to blend:".into(),
                    StepKind::Objects,
                ),
                ("Radius difference <0>:".into(), StepKind::Number),
            ],
            variable_points: false,
            // MEASURED: the page's option table, in the page's order. Defaults are OURS
            // (the page documents none): Trim=Yes follows Fillet's measured default.
            options: vec![
                OptionSpec {
                    name: "AlternateSolution".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(false)),
                },
                OptionSpec {
                    name: "RadiusDifference".into(),
                    kind: OptionKind::NumberValue,
                    default: None,
                },
                OptionSpec {
                    name: "Trim".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(true)),
                },
                OptionSpec {
                    name: "Join".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(false)),
                },
                OptionSpec {
                    name: "SubCrv".into(),
                    kind: OptionKind::Mode,
                    default: None,
                },
            ],
            preselect_names: 2,
            cancel_on_empty_set: true,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            // The adjust step takes a number only; the options are set at the curve steps.
            step_options: vec![vec![0, 1, 2, 3, 4], vec![0, 1, 2, 3, 4], Vec::new()],
        })
    })
    .clone()
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArcBlendState {
    picking: bool,
    subcrv_first: bool,
    subcrv_second: bool,
    /// The pick point of each object step (a typed name has none).
    picks: [Option<P3>; 2],
    /// Both curves are chosen: their data is asked for.
    chosen: Option<[String; 2]>,
    curve_revision: Option<u64>,
    curves: Vec<CurveData>,
    planned: Option<ArcBlendRequest>,
}

impl Default for ArcBlendState {
    fn default() -> Self {
        Self {
            picking: false,
            subcrv_first: false,
            subcrv_second: false,
            picks: [None, None],
            chosen: None,
            curve_revision: None,
            curves: Vec::new(),
            planned: None,
        }
    }
}

fn neg(p: P3) -> P3 {
    [-p[0], -p[1], -p[2]]
}
fn dist(a: P3, b: P3) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// OURS: the end of a curve nearer a pick point (ties take the start).
fn nearer(p: P3, start: P3, end: P3) -> End {
    if dist(p, start) <= dist(p, end) {
        End::Start
    } else {
        End::End
    }
}

impl ArcBlendState {
    pub fn role(&self, protocol: &Protocol) -> u32 {
        if self.picking {
            ROLE_SUBCRV
        } else if self.chosen_names(protocol).is_some() {
            if self.curves.len() < 2 {
                ROLE_CURVES
            } else {
                ROLE_ADJUST
            }
        } else if protocol.step_index == 0 {
            ROLE_FIRST
        } else {
            ROLE_SECOND
        }
    }

    /// The two chosen curve names: recorded when both object steps finish normally, or
    /// read from the protocol's args when a two-curve preselection filled them at begin().
    fn chosen_names(&self, protocol: &Protocol) -> Option<[String; 2]> {
        if let Some(c) = &self.chosen {
            return Some(c.clone());
        }
        if protocol.step_index >= 2 {
            let names = Self::names(protocol);
            if names.len() >= 2 {
                return Some([names[0].clone(), names[1].clone()]);
            }
        }
        None
    }

    fn names(protocol: &Protocol) -> Vec<String> {
        protocol
            .args
            .iter()
            .filter_map(|arg| match arg {
                Arg::Text(s) if !s.is_empty() => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        if let Input::Cancel = input {
            return Ok(Step::finish(Some(format!("{NAME} cancelled"))));
        }
        let (line, cursor) = match input {
            Input::Enter => ("", None),
            Input::Text(t) => (t, None),
            Input::TextWithCursor(t, p) => (t, Some(p)),
            _ => return Err(Error::Unsupported),
        };
        match self.role(protocol) {
            ROLE_SUBCRV => Ok(self.picked(protocol, line)),
            ROLE_CURVES => Err(Error::Unsupported),
            ROLE_ADJUST => self.adjust(protocol, line, ctx),
            _ => self.select(protocol, line, cursor, ctx),
        }
    }

    /// One object step: a typed name, the selection, or a click's pick point.
    fn select(
        &mut self,
        protocol: &mut Protocol,
        line: &str,
        cursor: Option<P3>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let raw = strip(line);
        let option =
            protocol.has_pending_option() || (!raw.is_empty() && protocol.matches_option(raw, ctx));
        if !option && raw.is_empty() && ctx.selection.is_empty() {
            return Ok(Step::finish(Some(format!("{NAME} cancelled"))));
        }
        let at = protocol.step_index;
        let was_first = at == 0;
        let (step, event) = protocol.feed_text_with_option_event(line, ctx);
        if !option && protocol.step_index == at + 1 {
            self.picks[at] = cursor;
        }
        if let Some(finish) = self.note_chosen(protocol) {
            return Ok(finish);
        }
        let mut out = self.option_event(protocol, step, event);
        if was_first && protocol.step_index == 1 && !self.picking {
            out.clear_selection = true;
        }
        Ok(out)
    }

    /// The `SubCrv` picker finished (`raw` = the sub-curve's name) or gave up (Enter).
    fn picked(&mut self, protocol: &mut Protocol, line: &str) -> Step {
        self.picking = false;
        let raw = strip(line);
        if raw.is_empty() {
            return Step::stay(None);
        }
        let was_first = protocol.step_index == 0;
        if was_first {
            self.subcrv_first = true;
        } else {
            self.subcrv_second = true;
        }
        let _ = protocol.advance_arg(Arg::Text(raw.to_owned()));
        let mut step = Step::stay(None);
        if let Some(finish) = self.note_chosen(protocol) {
            return finish;
        }
        if was_first && protocol.step_index == 1 {
            step.clear_selection = true;
        }
        step
    }

    /// Records the two chosen names once both object steps are done; `Some` refuses the
    /// command (OURS: a curve cannot blend with itself) when the same curve was chosen
    /// twice, Fillet's measured wording.
    fn note_chosen(&mut self, protocol: &Protocol) -> Option<Step> {
        if self.chosen.is_some() || protocol.step_index < 2 {
            return None;
        }
        let names = Self::names(protocol);
        if names.len() < 2 {
            return None;
        }
        if names[0].eq_ignore_ascii_case(&names[1]) {
            return Some(Step::finish(Some(format!(
                "{NAME}: select two DIFFERENT curves"
            ))));
        }
        self.chosen = Some([names[0].clone(), names[1].clone()]);
        None
    }

    /// One option event: `SubCrv` starts the picker at a curve step and is refused by
    /// name later; any other change re-plans a blend that is already fed.
    fn option_event(
        &mut self,
        protocol: &mut Protocol,
        mut step: Step,
        event: Option<OptionEvent>,
    ) -> Step {
        match event {
            Some(OptionEvent::Mode(name)) if name == "SubCrv" => {
                if self.chosen.is_none() {
                    self.picking = true;
                    step.message = None;
                } else {
                    step.message = Some(format!(
                        "{NAME}: SubCrv selects an input curve before it is chosen"
                    ));
                }
            }
            Some(OptionEvent::Set(_, _)) if self.chosen.is_some() && self.curves.len() == 2 => {
                match self.plan(protocol) {
                    Ok((request, msg)) => {
                        self.planned = Some(request);
                        self.sync_label(protocol);
                        step.message = Some(msg);
                    }
                    Err(msg) => return Step::finish(Some(msg)),
                }
            }
            _ => {}
        }
        step
    }

    /// The adjust step: Enter creates the planned blend; a typed number is the new
    /// `RadiusDifference` (the page's sign convention); an option by full name re-plans.
    fn adjust(
        &mut self,
        protocol: &mut Protocol,
        line: &str,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        if protocol.has_pending_option() {
            let (step, event) = protocol.feed_text_with_option_event(line, ctx);
            return Ok(self.option_event(protocol, step, event));
        }
        let raw = strip(line);
        if raw.is_empty() {
            return Ok(if self.planned.is_some() {
                Step::execute()
            } else {
                Step::finish(Some(format!("{NAME}: nothing to create")))
            });
        }
        if protocol.matches_option(raw, ctx) {
            let (step, event) = protocol.feed_text_with_option_event(line, ctx);
            return Ok(self.option_event(protocol, step, event));
        }
        let v = match text::parse_number(raw, ctx.model_unit) {
            Ok(v) if v.is_finite() => v,
            Ok(_) => {
                return Ok(Step::stay(Some(format!(
                    "{NAME}: the radius difference must be finite"
                ))))
            }
            Err(_) => {
                return Ok(Step::stay(Some(format!(
                    "{NAME}: {} is not a number",
                    text::repr(raw)
                ))))
            }
        };
        protocol.set_option_value("RadiusDifference", Value::Number(v));
        match self.plan(protocol) {
            Ok((request, msg)) => {
                self.planned = Some(request);
                self.sync_label(protocol);
                Ok(Step::stay(Some(msg)))
            }
            Err(msg) => Ok(Step::finish(Some(msg))),
        }
    }

    /// The adjust step's label shows the radius difference the next Enter would keep.
    fn sync_label(&self, protocol: &mut Protocol) {
        let d = delta_of(protocol).unwrap_or(0.0);
        protocol.set_step_label(
            2,
            format!("Radius difference <{}>:", text::format_num(d)),
        );
    }

    /// One fed record: the two curves in `chosen` order at one document revision; the
    /// second one plans the blend.
    pub fn feed_curve(
        &mut self,
        protocol: &mut Protocol,
        revision: u64,
        curve: CurveData,
    ) -> Result<Step, Error> {
        if self.role(protocol) != ROLE_CURVES {
            return Err(Error::Unsupported);
        }
        if let Some(expected) = self.curve_revision {
            if revision != expected {
                return Err(Error::Stale);
            }
        }
        let chosen = self.chosen_names(protocol).ok_or(Error::Malformed)?;
        if chosen.get(self.curves.len()) != Some(&curve.name) {
            return Err(Error::Malformed);
        }
        if self.curves.is_empty() {
            self.curve_revision = Some(revision);
        }
        self.curves.push(curve);
        if self.curves.len() < 2 {
            return Ok(Step::stay(None));
        }
        match self.plan(protocol) {
            Ok((request, msg)) => {
                self.planned = Some(request);
                self.sync_label(protocol);
                Ok(Step::stay(Some(msg)))
            }
            Err(msg) => Ok(Step::finish(Some(msg))),
        }
    }

    /// The pending effect, taken once (the engine's Execute transition).
    pub fn payload(&mut self) -> Option<Payload> {
        Some(Payload::CreateArcBlend(self.planned.take()?))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> ArcBlendSnapshot {
        let mut flags = 0u32;
        if self.picking {
            flags |= AB_SUBCRV_ACTIVE;
        }
        if self.subcrv_first {
            flags |= AB_SUBCRV_FIRST;
        }
        if self.subcrv_second {
            flags |= AB_SUBCRV_SECOND;
        }
        if self.planned.is_some() {
            flags |= AB_PLANNED;
        }
        let names = self
            .chosen_names(protocol)
            .map_or_else(|| Self::names(protocol), |c| c.to_vec());
        ArcBlendSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            role: self.role(protocol),
            flags,
            curve_count: self.curves.len(),
            names,
        }
    }

    fn options(protocol: &Protocol) -> (bool, bool, bool) {
        let flag = |n: &str, d: bool| match protocol.option_value(n) {
            Some(Value::Bool(b)) => *b,
            _ => d,
        };
        (
            flag("AlternateSolution", false),
            flag("Trim", true),
            flag("Join", false),
        )
    }

    /// Solve the blend and lay out its effect (OURS layouts; see the module doc).
    fn plan(&self, protocol: &Protocol) -> Result<(ArcBlendRequest, String), String> {
        let (c1, c2) = (&self.curves[0], &self.curves[1]);
        if c1.name.eq_ignore_ascii_case(&c2.name) {
            return Err(format!("{NAME}: select two DIFFERENT curves"));
        }
        for c in [c1, c2] {
            if !c.exists() {
                return Err(format!("No object named {}", text::repr(&c.name)));
            }
            if !c.is_curve() {
                return Err(format!("{NAME}: {} is not a curve", c.name));
            }
            if c.nurbs().is_none() {
                return Err(format!("{NAME}: {} has no NURBS form", c.name));
            }
            if c.closed() {
                return Err(format!("{NAME}: closed curves cannot be blended"));
            }
        }
        let (alternate, trim, join) = Self::options(protocol);
        let n1 = c1.nurbs().expect("checked above");
        let n2 = c2.nurbs().expect("checked above");
        let len1 = ArcLengthTable::new(&n1)
            .map(|t| t.total())
            .ok_or_else(|| format!("{NAME}: {} cannot be measured", c1.name))?;
        let len2 = ArcLengthTable::new(&n2)
            .map(|t| t.total())
            .ok_or_else(|| format!("{NAME}: {} cannot be measured", c2.name))?;
        if !(len1.is_finite() && len1 > 0.0 && len2.is_finite() && len2 > 0.0) {
            return Err(format!("{NAME}: the curves cannot be measured"));
        }
        // OURS end selection: a pick takes its curve's nearest end; with one pick the
        // other curve takes the end nearest that tangent point; with none, the closest
        // pair of ends blends.
        let (t01, t11) = n1.domain();
        let (t02, t12) = n2.domain();
        let (p1s, p1e) = (n1.point(t01), n1.point(t11));
        let (p2s, p2e) = (n2.point(t02), n2.point(t12));
        let end1 = match (self.picks[0], self.picks[1]) {
            (Some(p0), Some(p1)) => (nearer(p0, p1s, p1e), nearer(p1, p2s, p2e)),
            (Some(p0), None) => {
                let e1 = nearer(p0, p1s, p1e);
                let q = if e1 == End::Start { p1s } else { p1e };
                (e1, nearer(q, p2s, p2e))
            }
            (None, Some(p1)) => {
                let e2 = nearer(p1, p2s, p2e);
                let q = if e2 == End::Start { p2s } else { p2e };
                (nearer(q, p1s, p1e), e2)
            }
            (None, None) => {
                let mut best: Option<(f64, End, End)> = None;
                for a in [End::Start, End::End] {
                    for b in [End::Start, End::End] {
                        let pa = if a == End::Start { p1s } else { p1e };
                        let pb = if b == End::Start { p2s } else { p2e };
                        let d = dist(pa, pb);
                        if best.map_or(true, |(bd, _, _)| d < bd) {
                            best = Some((d, a, b));
                        }
                    }
                }
                let (_, a, b) = best.expect("four candidates");
                (a, b)
            }
        };
        let (end1, end2) = end1;
        // OURS default extent: a fraction of the shorter input's length (the page
        // documents none).
        let extent = DEFAULT_EXTENT_FRACTION * len1.min(len2);
        let frame1 = solver::end_frame(&n1, end1 == End::Start, extent)
            .ok_or_else(|| format!("{NAME}: {} is too short to blend", c1.name))?;
        let frame2 = solver::end_frame(&n2, end2 == End::Start, extent)
            .ok_or_else(|| format!("{NAME}: {} is too short to blend", c2.name))?;
        // OURS travel rule: the chain leaves curve 1 along its travel and arrives at
        // curve 2 along its travel (derivative = the increasing-parameter tangent).
        let (p1, u1, t1) = frame1;
        let (p2, u2, t2) = frame2;
        let e1 = BlendEnd {
            point: p1,
            travel: if end1 == End::End { u1 } else { neg(u1) },
        };
        let e2 = BlendEnd {
            point: p2,
            travel: if end2 == End::Start { u2 } else { neg(u2) },
        };
        let delta = delta_of(protocol);
        let sol = solver::solve(&e1, &e2, delta, alternate).map_err(|e| match e {
            BlendError::BadInput => format!("{NAME}: the blend ends are not usable"),
            BlendError::DegenerateEnds => {
                format!("{NAME}: the curve ends are collinear; a two-arc blend needs a plane")
            }
            BlendError::NonCoplanar => {
                format!("{NAME}: the curves are not coplanar near the blend ends")
            }
            BlendError::NoSolution => {
                format!("{NAME}: no blend arc fits these curve ends")
            }
        })?;
        let arc1 = arc_output(&sol.arcs[0]).ok_or_else(|| {
            format!("{NAME}: the blend arc is degenerate (nothing changed)")
        })?;
        let arc2 = arc_output(&sol.arcs[1]).ok_or_else(|| {
            format!("{NAME}: the blend arc is degenerate (nothing changed)")
        })?;
        let piece = |c: &CurveData, n: &narwhal_pure_core::nearest::Nurbs, end: End, t: f64| {
            let (t0, t1) = n.domain();
            let (a, b) = if end == End::End { (t0, t) } else { (t, t1) };
            piece_of(c, a, b).ok_or_else(|| {
                format!("{NAME}: {} has no curve to keep at the blend", c.name)
            })
        };
        let (actions, flags, curves, head, tail) = if join && trim {
            // OURS: one chain (piece, arc, arc, piece) replacing the first input; the
            // second input is deleted (Fillet's Join=Yes layout).
            let chain = vec![
                piece(c1, &n1, end1, t1)?,
                arc1,
                arc2,
                piece(c2, &n2, end2, t2)?,
            ];
            if !chain_ok(&chain) {
                return Err(format!(
                    "{NAME}: the blend did not join to the trimmed curves (nothing changed)"
                ));
            }
            (
                [REPLACE, DELETE],
                0,
                group(chain, 0),
                format!("{NAME}: two-arc blend and joined"),
                String::new(),
            )
        } else if join {
            // OURS: the two arcs become ONE new object; the inputs stay.
            (
                [KEEP, KEEP],
                ADD_BLEND,
                group(vec![arc1, arc2], 2),
                format!("{NAME}: two-arc blend and joined"),
                String::new(),
            )
        } else if trim {
            (
                [REPLACE, REPLACE],
                ADD_BLEND | ADD_BLEND2,
                [
                    group(vec![piece(c1, &n1, end1, t1)?], 0),
                    group(vec![piece(c2, &n2, end2, t2)?], 1),
                    group(vec![arc1], 2),
                    group(vec![arc2], 3),
                ]
                .concat(),
                format!("{NAME}: two-arc blend"),
                " (inputs trimmed)".into(),
            )
        } else {
            (
                [KEEP, KEEP],
                ADD_BLEND | ADD_BLEND2,
                group(vec![arc1], 2).into_iter().chain(group(vec![arc2], 3)).collect(),
                format!("{NAME}: two-arc blend"),
                String::new(),
            )
        };
        let request = ArcBlendRequest {
            names: vec![c1.name.clone(), c2.name.clone()],
            actions,
            flags,
            curves,
            delta: delta.unwrap_or(0.0),
            alternate,
            extents: [extent; 2],
            ends: [end1, end2],
            head,
            tail,
        };
        let msg = if sol.equal_radii {
            format!(
                "{NAME}: two arcs of radius {} -- press Enter to create",
                text::format_num(sol.r1)
            )
        } else {
            format!(
                "{NAME}: two arcs, radii {} and {} -- press Enter to create",
                text::format_num(sol.r1),
                text::format_num(sol.r2)
            )
        };
        Ok((request, msg))
    }
}

/// The `RadiusDifference` option's value (`None` = the page's type-zero auto mode).
fn delta_of(protocol: &Protocol) -> Option<f64> {
    match protocol.option_value("RadiusDifference") {
        Some(Value::Number(v)) if v.is_finite() => Some(*v),
        _ => None,
    }
}

/// One solved arc as an exact rational degree-2 NURBS arc (the solver's frame already
/// carries the turn direction in `yaxis`).
fn arc_output(a: &ArcGeom) -> Option<OutputCurve> {
    let sweep = a.sweep.abs();
    if !(sweep.is_finite() && sweep > 0.0) {
        return None;
    }
    let (knots, cvs) = arc_nurbs(a.center, a.xaxis, a.yaxis, a.radius, (0.0, sweep))?;
    OutputCurve::new(KIND_ARC, JOIN_JOINED, 0, 2, true, &knots, &cvs).ok()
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

/// Every piece starts where the one before it ends (within [`CHAIN_TOL`]).
fn curve_ends(c: &OutputCurve) -> Option<(P3, P3)> {
    let d = c.data.as_ref()?;
    let n = d.nurbs()?;
    let (t0, t1) = n.domain();
    Some((n.point(t0), n.point(t1)))
}

fn chain_ok(chain: &[OutputCurve]) -> bool {
    chain.windows(2).all(|w| {
        matches!(
            (curve_ends(&w[0]), curve_ends(&w[1])),
            (Some((_, e0)), Some((s1, _))) if dist(e0, s1) <= CHAIN_TOL
        )
    })
}

/// The class a piece of `c` is rebuilt as: a line or polyline stays one, an arc an arc
/// (Fillet's rule).
fn kind_of(c: &CurveData, cv_count: usize) -> u32 {
    if c.degree == 1 && !c.rational {
        if cv_count == 2 {
            KIND_LINE
        } else {
            KIND_POLYLINE
        }
    } else if c.degree == 2 && c.flags & crate::curve_input::CURVE_KIND_ARC != 0 {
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

/// `Curve.Trim(a, b)`: the exact piece of `c` over `[a, b]` (openNURBS `Trim`).
fn piece_of(c: &CurveData, a: f64, b: f64) -> Option<OutputCurve> {
    let (knots, cvs) = trimmed(c.degree + 1, c.rational, &c.knots, &c.cvs, a, b)?;
    output(c, &knots, &cvs)
}
