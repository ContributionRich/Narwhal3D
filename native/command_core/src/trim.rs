//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Trim` of curves by cutting curves. MEASURED from `commands.py` `TrimCmd` (the
//! compatibility path) and the reference ("Select cutting objects ( ... )" ->
//! "Select object to trim, select pressing Shift to extend ( ExtendCuttingLines=No
//! ApparentIntersections=Yes Line )"; a click trims at once and the command waits for the next
//! pick; Enter ends; nothing is previewed on hover).
//!
//! The host feeds the exact NURBS form of every cutting object once the cutters are chosen
//! (`nc_session_feed_curve`). Each pick is a point (typed or clicked); the host then resolves
//! WHICH object lies under it -- picking stays host-side -- and feeds that object's exact data
//! (`ROLE_TARGET`), or, when nothing trimmable is there, its reason as typed text. Rust solves
//! the cut parameters on the exact data (`split::cut_values`, the same solver as `Split`),
//! chooses the piece under the pick, and keeps the spans on either side of it: on an open
//! curve up to two curves, on a closed curve ONE curve, joined across the seam. Only the
//! crossings that bracket the pick are cut (report #128: later picks must still find their
//! crossings). The host cuts its curve at the given parameters (keeping its class: exact,
//! never faceted) and replaces it in one Undo record; a picked single surface is trimmed by
//! the host's exact surface kernel. The session then continues (`Transition::Continue`) for
//! the next pick; a trimmed cutting object keeps cutting as its remaining pieces.

use crate::curve_input::{CurveData, CURVE_HOST_SPLITS_EXACT, CURVE_SINGLE_SURFACE};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    Arg, Context, Descriptor, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use crate::split::{cut_values_with_extend, CutValues, CUT_TOL};
use narwhal_pure_core::curvex_cut_policy::plan_splits;
use narwhal_pure_core::nearest::search;
use std::sync::{Arc, OnceLock};

const NAME: &str = "Trim";
/// MEASURED (reference): the first prompt has no "Press Enter when done".
pub const SELECT: &str = "Select cutting objects:";
/// MEASURED (research_preview_14 R5 Trim).
pub const PICK: &str = "Select object to trim, select pressing Shift to extend:";
/// MEASURED `TrimCmd.prompt` once something was trimmed.
const PICK_AGAIN: &str =
    "Select object to trim, select pressing Shift to extend. Press Enter when done:";
/// MEASURED `commands._SURFACE_REFUSAL` for trimming.
const SURFACE_REFUSAL: &str = "trimming POLYSURFACES and solids is not implemented yet -- \
single surfaces, planar or curved, are exact, but the only polysurface trimmer available here \
is mesh-derived and would facet it";
/// MEASURED `trim._TRIM_EVIDENCE_NAMES`.
const EVIDENCE_NAMES: usize = 8;

/// `NcDivideState.role` for Trim.
pub const ROLE_SELECT: u32 = 0;
/// The next pick: a point (typed or clicked).
pub const ROLE_PICK: u32 = 1;
/// Feed `names[curve_count]` (a cutting object) with `nc_session_feed_curve`, in order.
pub const ROLE_CURVES: u32 = 2;
/// Feed the object under the pick (`nc_session_preview_points` gives it) with
/// `nc_session_feed_curve`, or type why nothing trimmable is there.
pub const ROLE_TARGET: u32 = 3;
/// A value sub-prompt is open at the pick step: typed text only.
pub const ROLE_OPTION: u32 = 4;

/// Effect item kinds (the first row's `kind`).
pub const ITEM_CURVE: u32 = 0;
pub const ITEM_SURFACE: u32 = 1;
/// Effect flags: the kept spans form ONE curve joined across a closed curve's seam.
pub const TRIM_JOINED: u32 = 1;
/// The removed piece runs across the seam (`removed` = `[last cut, first cut]`).
pub const TRIM_REMOVED_WRAPS: u32 = 2;

/// One pick's trim.
#[derive(Clone, Debug, PartialEq)]
pub struct TrimRequest {
    /// The trimmed object, then (for a surface) the cutting curves.
    pub names: Vec<String>,
    pub kind: u32,
    /// The kept spans on the fed NURBS parameters, in output order.
    pub spans: Vec<[f64; 2]>,
    pub flags: u32,
    /// The removed span on the fed NURBS parameters.
    pub removed: [f64; 2],
    /// The removed piece's start and end points (the transcript evidence).
    pub removed_ends: [[f64; 3]; 2],
    pub pick: [f64; 3],
    /// The cutting objects other than the target, as named (the transcript evidence).
    pub used: Vec<String>,
}

impl TrimRequest {
    /// `[kind, spans, flags]`, the spans `[a, b, 0]`, `[removed_lo, removed_hi, 0]`, the pick.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mut rows = vec![[
            f64::from(self.kind),
            self.spans.len() as f64,
            f64::from(self.flags),
        ]];
        rows.extend(self.spans.iter().map(|s| [s[0], s[1], 0.0]));
        rows.push([self.removed[0], self.removed[1], 0.0]);
        rows.push(self.pick);
        rows
    }

    fn target(&self) -> &str {
        &self.names[0]
    }
}

pub fn descriptor() -> Arc<Descriptor> {
    static TRIM: OnceLock<Arc<Descriptor>> = OnceLock::new();
    TRIM.get_or_init(|| {
        let option = |name: &str, kind: OptionKind, default: Option<Value>| OptionSpec {
            name: name.into(),
            kind,
            default,
        };
        Arc::new(Descriptor {
            name: NAME.into(),
            steps: vec![
                (SELECT.into(), StepKind::ObjectsMulti),
                (PICK.into(), StepKind::Point),
            ],
            variable_points: false,
            options: vec![
                option(
                    "ExtendCuttingLines",
                    OptionKind::Toggle,
                    Some(Value::Bool(false)),
                ),
                option(
                    "ApparentIntersections",
                    OptionKind::Toggle,
                    Some(Value::Bool(true)),
                ),
                option("Line", OptionKind::Mode, None),
            ],
            preselect_names: 1,
            cancel_on_empty_set: true,
            silent_empty_cancel: false,
            mode_switches: Vec::new(),
            step_options: Vec::new(),
        })
    })
    .clone()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrimState {
    /// The cutting objects, once chosen; `cutter_data[i]` is `cutters[i]`'s fed data.
    cutters: Option<Vec<String>>,
    cutter_data: Vec<CurveData>,
    /// A pick point was accepted: the object under it is asked for next.
    awaiting_target: bool,
    /// The trim the last fed target asked for (taken by the effect).
    planned: Option<TrimRequest>,
    trimmed: usize,
    /// Enter ended the command after at least one trim (an acknowledged finish).
    done: bool,
}

fn names_of(arg: Option<&Arg>) -> Vec<String> {
    match arg {
        Some(Arg::Names(n)) => n.clone(),
        Some(Arg::Text(n)) if !n.is_empty() => vec![n.clone()],
        _ => Vec::new(),
    }
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn yes_no(v: bool) -> &'static str {
    if v {
        "Yes"
    } else {
        "No"
    }
}

impl TrimState {
    fn sync(&mut self, protocol: &Protocol) {
        if self.cutters.is_none() && protocol.step_index >= 1 {
            self.cutters = Some(names_of(protocol.args.first()));
        }
    }

    /// The cutting objects the host must feed now, and how many are fed.
    fn wanted(&self, protocol: &Protocol) -> (Vec<String>, usize) {
        let mut probe = self.clone();
        probe.sync(protocol);
        match &probe.cutters {
            Some(c) if probe.cutter_data.len() < c.len() => (c.clone(), probe.cutter_data.len()),
            _ => (Vec::new(), 0),
        }
    }

    pub fn trimmed(&self) -> usize {
        self.trimmed
    }

    /// Enter ended the command after at least one trim.
    pub fn done(&self) -> bool {
        self.done
    }

    pub fn role(&self, protocol: &Protocol) -> u32 {
        if !self.wanted(protocol).0.is_empty() {
            ROLE_CURVES
        } else if self.awaiting_target {
            ROLE_TARGET
        } else if protocol.step_index == 0 {
            ROLE_SELECT
        } else if protocol.has_pending_option() {
            ROLE_OPTION
        } else {
            ROLE_PICK
        }
    }

    /// Back to the pick step with the current cutting objects (`TrimCmd.execute`'s reset).
    fn reset_pick(&mut self, protocol: &mut Protocol) {
        let cutters = self.cutters.clone().unwrap_or_default();
        protocol.args = vec![Arg::Names(cutters)];
        protocol.step_index = 1;
        self.awaiting_target = false;
        self.planned = None;
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        self.sync(protocol);
        if let Input::Cancel = input {
            return Ok(Step::finish(Some(format!("{NAME} cancelled"))));
        }
        match self.role(protocol) {
            ROLE_CURVES => return Err(Error::Unsupported),
            ROLE_TARGET => {
                // The host found nothing trimmable under the pick: its reason, refused by name.
                let reason = match input {
                    Input::Text(t) | Input::TextWithCursor(t, _) if !t.trim().is_empty() => t,
                    _ => return Err(Error::Unsupported),
                };
                self.reset_pick(protocol);
                return Ok(Step::stay(Some(format!(
                    "{NAME}: {} -- {SURFACE_REFUSAL}",
                    reason.trim()
                ))));
            }
            _ => {}
        }
        let at_pick = protocol.step_index == 1 && !protocol.has_pending_option();
        let (step, event) = match input {
            Input::Point(p) if at_pick => match protocol.feed_point(p) {
                Some(step) => (step, None),
                None => return Err(Error::Unsupported),
            },
            Input::Enter | Input::Text(_) | Input::TextWithCursor(..) => {
                let line = match input {
                    Input::Text(t) | Input::TextWithCursor(t, _) => t,
                    _ => "",
                };
                if at_pick && crate::protocol::strip(line).is_empty() {
                    // MEASURED `TrimCmd._feed`: Enter at the pick ends the command.
                    self.done = self.trimmed > 0;
                    let message = self
                        .done
                        .then(|| format!("Trimmed {} time(s)", self.trimmed));
                    return Ok(Step::finish(message));
                }
                protocol.feed_text_with_option_event(line, ctx)
            }
            _ => return Err(Error::Unsupported),
        };
        if let Some(OptionEvent::Set(name, Value::Bool(v))) = &event {
            // MEASURED `TrimCmd.on_option_set`: `ApparentIntersections=No` is not implemented yet.
            if name == "ApparentIntersections" && !*v {
                protocol.set_option_value(name, Value::Bool(true));
                return Ok(Step::stay(Some(format!(
                    "{NAME}: {name}={} is not implemented yet",
                    yes_no(*v)
                ))));
            }
        }
        if matches!(step.next, crate::protocol::Next::Execute) {
            // MEASURED `TrimCmd.execute`: a surface cutter is refused before anything is picked.
            if let Some(c) = self
                .cutter_data
                .iter()
                .find(|c| c.exists() && !c.is_curve())
            {
                return Ok(Step::finish(Some(format!(
                    "{NAME}: {} is not a curve -- trimming with a surface is not implemented yet",
                    c.name
                ))));
            }
            // A pick: the host is asked for the object under it.
            self.awaiting_target = true;
            return Ok(Step::stay(step.message));
        }
        self.sync(protocol);
        Ok(step)
    }

    /// Prompt override: "Press Enter when done" once something was trimmed.
    pub fn prompt(&self, protocol: &Protocol) -> Option<String> {
        (self.trimmed > 0 && protocol.step_index == 1 && !protocol.has_pending_option())
            .then(|| protocol.prompt_with_base(Some(PICK_AGAIN)))
    }

    fn pick(protocol: &Protocol) -> Option<[f64; 3]> {
        protocol.args.iter().rev().find_map(|a| match a {
            Arg::Point(p) => Some(*p),
            _ => None,
        })
    }

    /// A cutting object (`ROLE_CURVES`) or the object under the pick (`ROLE_TARGET`).
    pub fn feed_curve(&mut self, protocol: &mut Protocol, curve: CurveData) -> Result<Step, Error> {
        self.sync(protocol);
        let (names, at) = self.wanted(protocol);
        if !names.is_empty() {
            if names.get(at) != Some(&curve.name) {
                return Err(Error::Malformed);
            }
            self.cutter_data.push(curve);
            return Ok(Step::stay(None));
        }
        if !self.awaiting_target {
            return Err(Error::Unsupported);
        }
        if !curve.exists() {
            return Err(Error::Malformed);
        }
        let pick = Self::pick(protocol).ok_or(Error::Malformed)?;
        let extend_cutting_lines = matches!(
            protocol.option_value("ExtendCuttingLines"),
            Some(Value::Bool(true))
        );
        match self.plan(&curve, pick, extend_cutting_lines) {
            Ok(request) => {
                self.planned = Some(request);
                Ok(Step::execute())
            }
            Err((message, true)) => Ok(Step::finish(Some(message))),
            Err((message, false)) => {
                self.reset_pick(protocol);
                Ok(Step::stay(Some(message)))
            }
        }
    }

    /// MEASURED `TrimCmd.execute`: the trim of `target` at `pick`, or the refusal and
    /// whether it ends the command.
    fn plan(
        &self,
        target: &CurveData,
        pick: [f64; 3],
        extend_cutting_lines: bool,
    ) -> Result<TrimRequest, (String, bool)> {
        for c in &self.cutter_data {
            if c.exists() && !c.is_curve() {
                return Err((
                    format!(
                        "{NAME}: {} is not a curve -- trimming with a surface is not \
                         implemented yet",
                        c.name
                    ),
                    true,
                ));
            }
        }
        let cutters = self.cutters.clone().unwrap_or_default();
        let used: Vec<String> = cutters
            .iter()
            .filter(|n| !same(n, &target.name))
            .cloned()
            .collect();
        if !target.is_curve() {
            if target.flags & (CURVE_SINGLE_SURFACE | CURVE_HOST_SPLITS_EXACT) == 0 {
                return Err((format!("{NAME}: {}: {SURFACE_REFUSAL}", target.name), false));
            }
            let names = std::iter::once(target.name.clone())
                .chain(
                    self.cutter_data
                        .iter()
                        .filter(|c| c.is_curve())
                        .map(|c| c.name.clone()),
                )
                .collect();
            return Ok(TrimRequest {
                names,
                kind: ITEM_SURFACE,
                spans: Vec::new(),
                flags: 0,
                removed: [0.0, 0.0],
                removed_ends: [pick, pick],
                pick,
                used,
            });
        }
        let mine: Vec<&CurveData> = self
            .cutter_data
            .iter()
            .filter(|c| c.exists() && !same(&c.name, &target.name))
            .collect();
        if mine.is_empty() {
            return Err((
                format!(
                    "{NAME}: {} is the only cutting object -- it cannot cut itself",
                    target.name
                ),
                false,
            ));
        }
        let refuse = |why: String| Err((format!("{NAME}: {}: {why}", target.name), false));
        let CutValues {
            params,
            saw_non_line,
        } = match cut_values_with_extend(target, &mine, CUT_TOL, extend_cutting_lines) {
            Ok(v) => v,
            Err(why) => return refuse(why),
        };
        let non_line_note = extend_cutting_lines && saw_non_line;
        let Some(params) = params else {
            return Err((self.not_crossed(target, non_line_note), false));
        };
        let Some(nurbs) = target.nurbs() else {
            return refuse("it has no NURBS form".into());
        };
        let (t0, t1) = nurbs.domain();
        let closed = target.closed();
        let Ok(plan) = plan_splits(t0, t1, closed, true, &params) else {
            return refuse("the cut parameters are not finite".into());
        };
        let cuts = plan.interior_cuts;
        let Some(choice) = choose(t0, t1, closed, plan.rejoin_seam, &cuts, || {
            search(&nurbs, pick, closed).t
        }) else {
            return Err((self.not_crossed(target, non_line_note), false));
        };
        Ok(TrimRequest {
            names: vec![target.name.clone()],
            kind: ITEM_CURVE,
            removed_ends: [
                nurbs.point(choice.removed[0]),
                nurbs.point(choice.removed[1]),
            ],
            spans: choice.spans,
            flags: choice.flags,
            removed: choice.removed,
            pick,
            used,
        })
    }

    fn not_crossed(&self, target: &CurveData, non_line_note: bool) -> String {
        if non_line_note {
            // OURS: non-line cutters are not extended; report clearly when no direct cut occurs.
            format!(
                "{NAME}: the cutting objects do not cross {} (non-line cutters are not extended)",
                target.name
            )
        } else {
            format!("{NAME}: the cutting objects do not cross {}", target.name)
        }
    }

    pub fn payload(&mut self) -> Option<Payload> {
        self.planned.take().map(Payload::TrimCurves)
    }

    pub fn snapshot(&self, protocol: &Protocol) -> crate::divide::DivideSnapshot {
        let (wanted, at) = self.wanted(protocol);
        let names = if wanted.is_empty() {
            self.cutters
                .clone()
                .unwrap_or_else(|| names_of(protocol.args.first()))
        } else {
            wanted
        };
        crate::divide::DivideSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            role: self.role(protocol),
            flags: 0,
            curve_count: at,
            value: self.trimmed as f64,
            names,
        }
    }

    /// The host's APPLIED outcome: `text` = the replacement pieces' display names, one per line
    /// (empty: nothing left). A trimmed cutting object keeps cutting as its pieces, whose exact
    /// data is asked for next. Returns the message.
    pub fn applied(
        &mut self,
        protocol: &mut Protocol,
        request: &TrimRequest,
        text: &str,
    ) -> Option<String> {
        let new: Vec<String> = if text.is_empty() {
            Vec::new()
        } else {
            text.split('\n').map(str::to_owned).collect()
        };
        if new.iter().any(String::is_empty) {
            return None;
        }
        let target = request.target();
        if let Some(cutters) = &self.cutters {
            if cutters.iter().any(|n| same(n, target)) {
                let mut names = Vec::new();
                let mut data = Vec::new();
                for (i, n) in cutters.iter().enumerate() {
                    if !same(n, target) {
                        names.push(n.clone());
                        if let Some(d) = self.cutter_data.get(i) {
                            data.push(d.clone());
                        }
                    }
                }
                names.extend(new.iter().cloned());
                self.cutters = Some(names);
                self.cutter_data = data;
            }
        }
        self.trimmed += 1;
        self.reset_pick(protocol);
        let shown = if new.is_empty() {
            "nothing left".to_owned()
        } else {
            new.join(", ")
        };
        let mut message = format!("Trimmed {target} -> {shown}");
        if request.kind == ITEM_CURVE {
            message.push_str(&evidence(request));
        }
        Some(message)
    }

    /// The host's FAILED outcome: nothing changed; its reason is the message.
    pub fn failed(&mut self, protocol: &mut Protocol) {
        self.reset_pick(protocol);
    }
}

/// The chosen trim on the parameters of one curve.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub spans: Vec<[f64; 2]>,
    pub flags: u32,
    pub removed: [f64; 2],
}

/// The piece under the pick and what remains, from the interior cuts `cuts` (sorted) of a curve
/// on `[t0, t1]`. `rejoin_seam`: a closed curve whose seam is not a cut, so its first and last
/// pieces are one piece across the seam. `pick_t` is the pick's closest parameter (the piece
/// nearest the pick holds the closest point). `None` when the cuts make fewer than two pieces.
/// MEASURED `bridge.trim_split_pieces`.
pub fn choose(
    t0: f64,
    t1: f64,
    closed: bool,
    rejoin_seam: bool,
    cuts: &[f64],
    pick_t: impl FnOnce() -> f64,
) -> Option<Choice> {
    let pieces = if rejoin_seam {
        cuts.len()
    } else {
        cuts.len() + 1
    };
    if cuts.is_empty() || pieces < 2 {
        return None;
    }
    let t = pick_t();
    let eps = (t1 - t0) * 1e-9;
    let (first, last) = (cuts[0], cuts[cuts.len() - 1]);
    if rejoin_seam && (t < first || t > last) {
        // The removed piece runs across the seam: the rest is one span inside the domain.
        return Some(Choice {
            spans: vec![[first, last]],
            flags: TRIM_REMOVED_WRAPS,
            removed: [last, first],
        });
    }
    let mut bounds = Vec::with_capacity(cuts.len() + 2);
    if !rejoin_seam {
        bounds.push(t0);
    }
    bounds.extend_from_slice(cuts);
    if !rejoin_seam {
        bounds.push(t1);
    }
    let i = bounds
        .windows(2)
        .position(|w| t <= w[1])
        .unwrap_or(bounds.len() - 2);
    let (lo, hi) = (bounds[i], bounds[i + 1]);
    let order = if closed {
        [[hi, t1], [t0, lo]]
    } else {
        [[t0, lo], [hi, t1]]
    };
    let spans: Vec<[f64; 2]> = order.into_iter().filter(|s| s[1] - s[0] > eps).collect();
    let flags = if closed && spans.len() == 2 {
        TRIM_JOINED
    } else {
        0
    };
    Some(Choice {
        spans,
        flags,
        removed: [lo, hi],
    })
}

/// MEASURED `commands._trim_evidence`.
fn evidence(request: &TrimRequest) -> String {
    let p = request.pick;
    let used = &request.used;
    let mut shown = used
        .iter()
        .take(EVIDENCE_NAMES)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if used.len() > EVIDENCE_NAMES {
        shown.push_str(&format!(" (+{} more)", used.len() - EVIDENCE_NAMES));
    }
    if shown.is_empty() {
        shown = "none".into();
    }
    let [a, b] = request.removed_ends;
    format!(
        " | pick ({:.3}, {:.3}, {:.3}) on {}; cutters {shown}; removed ({:.3}, {:.3}, {:.3}) to \
         ({:.3}, {:.3}, {:.3})",
        p[0],
        p[1],
        p[2],
        request.target(),
        a[0],
        a[1],
        a[2],
        b[0],
        b[1],
        b[2]
    )
}
