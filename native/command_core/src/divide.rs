//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Divide`: points along curves, or the curves split, at equal arc length, equal
//! segment count or equal chord length. MEASURED from the retired `commands.py`
//! `DivideCmd` (help: "Select curves. Type the number of segments. Or, click the Length
//! or EqualChordLength option and enter a number."): the curves first, then the number;
//! `Length` / `EqualChordLength` relabel the number step; `Split` cuts each curve,
//! `DeleteRemainder` drops a Length/EqualChordLength run's shorter last piece,
//! `MarkEnds` adds a point at each end (one for a closed curve) unless a division point
//! is already there, `GroupOutput` groups what one run made, and `SubCrv` divides part of
//! one curve (with `Split` refused by name: SubCrv does not modify the source curve).
//!
//! Once the number is known the session asks for curves: the host feeds each selected
//! object's exact NURBS form (`nc_session_feed_curve`) and every station is solved here on
//! that exact curve -- arc-length inversion (`narwhal_pure_core::arclength`) or the
//! equal-chord walk (`narwhal_pure_core::divide_chord`); nothing is sampled. The effect
//! carries the points, or the cut parameters on the fed curve, plus the end marks. The
//! host only adds the points, splits the curves and groups, in one Undo record.

use crate::curve_input::CurveData;
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    strip, Context, Descriptor, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind,
    Value,
};
use crate::text;
use narwhal_pure_core::arclength::ArcLengthTable;
use narwhal_pure_core::divide_chord::{
    solve_equal_chord_params, DIVIDE_CHORD_ERR_CHORD_TOO_LONG, DIVIDE_CHORD_ERR_ZERO_LENGTH,
};
use narwhal_pure_core::printwidths::py_repr_float;
use std::sync::{Arc, OnceLock};

const NAME: &str = "Divide";
pub const SELECT: &str = "Select curves to divide:";
pub const COUNT_PROMPT: &str = "Number of segments:";
pub const LENGTH_PROMPT: &str = "Length:";
pub const CHORD_PROMPT: &str = "Chord length:";
/// MEASURED `DivideCmd._subcrv_preflight` / `on_option_set`.
pub const SPLIT_WITH_SUBCRV: &str =
    "Divide: Split with SubCrv is not supported (SubCrv does not modify the source curve)";
/// OURS: bounds on what one run may create.
pub const MAX_SEGMENTS: f64 = 1_048_576.0;
pub const MAX_ITEMS: usize = 1 << 22;

/// `NcDivideState.role`.
pub const ROLE_SELECT: u32 = 0;
pub const ROLE_VALUE: u32 = 1;
/// Feed every selected object with `nc_session_feed_curve`, in `names` order.
pub const ROLE_CURVES: u32 = 2;
/// The host's SubCrv picker runs: feed the source curve's name when it finishes, Enter
/// when it gave up, Cancel to cancel.
pub const ROLE_SUBCRV: u32 = 3;

/// `NcDivideState.flags`.
pub const DIVIDE_LENGTH: u32 = 1;
pub const DIVIDE_CHORD: u32 = 2;
pub const DIVIDE_SPLIT: u32 = 4;
pub const DIVIDE_DELETE_REMAINDER: u32 = 8;
pub const DIVIDE_MARK_ENDS: u32 = 16;
pub const DIVIDE_GROUP_OUTPUT: u32 = 32;
pub const DIVIDE_SUBCRV: u32 = 64;
pub const DIVIDE_HAS_VALUE: u32 = 128;

/// Effect header flags (`rows()[0][1]`).
pub const EFFECT_SPLIT: u32 = 1;
pub const EFFECT_GROUP: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Count,
    Length,
    Chord,
}

/// One curve's result: points (or `[t, 0, 0]` cut parameters on the fed curve when
/// splitting), end marks, and whether the host drops the last (shorter) piece.
#[derive(Clone, Debug, PartialEq)]
pub struct DividePlan {
    pub name: String,
    pub items: Vec<[f64; 3]>,
    pub marks: Vec<[f64; 3]>,
    pub delete_last: bool,
    /// Measured from the picked end: the remainder piece is the FIRST one, so
    /// `delete_last` drops the first piece instead (effect row value 2).
    pub remainder_first: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DivideRequest {
    /// The divided curves, one per plan, in order.
    pub names: Vec<String>,
    pub plans: Vec<DividePlan>,
    pub split: bool,
    pub group: bool,
    /// `DeleteRemainder=Yes` with `Split=No` (said in the message).
    pub remainder_ignored: bool,
    pub non_curves: usize,
}

impl DivideRequest {
    /// `[curves, EFFECT_* flags, 0]`, then per curve `[items, marks, delete_last]`, its
    /// items and its marks.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mut flags = 0;
        if self.split {
            flags |= EFFECT_SPLIT;
        }
        if self.group {
            flags |= EFFECT_GROUP;
        }
        let mut rows = vec![[self.plans.len() as f64, f64::from(flags), 0.0]];
        for plan in &self.plans {
            rows.push([
                plan.items.len() as f64,
                plan.marks.len() as f64,
                match (plan.delete_last, plan.remainder_first) {
                    (false, _) => 0.0,
                    (true, false) => 1.0,
                    (true, true) => 2.0,
                },
            ]);
            rows.extend_from_slice(&plan.items);
            rows.extend_from_slice(&plan.marks);
        }
        rows
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DivideSnapshot {
    pub step_index: usize,
    pub step_count: usize,
    pub role: u32,
    pub flags: u32,
    pub curve_count: usize,
    pub value: f64,
    pub names: Vec<String>,
}

pub fn descriptor() -> Arc<Descriptor> {
    static DIVIDE: OnceLock<Arc<Descriptor>> = OnceLock::new();
    DIVIDE
        .get_or_init(|| {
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
                name: NAME.into(),
                steps: vec![
                    (SELECT.into(), StepKind::ObjectsMulti),
                    (COUNT_PROMPT.into(), StepKind::Number),
                ],
                variable_points: false,
                options: vec![
                    mode("Length"),
                    mode("EqualChordLength"),
                    toggle("Split"),
                    toggle("DeleteRemainder"),
                    toggle("MarkEnds"),
                    toggle("GroupOutput"),
                    mode("SubCrv"),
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
pub struct DivideState {
    mode: Mode,
    value: Option<f64>,
    /// The host's SubCrv picker is running.
    picking: bool,
    /// A sub-curve was picked: it is the one curve divided.
    subcrv: bool,
    curves: Vec<CurveData>,
}

fn flag(protocol: &Protocol, name: &str) -> bool {
    matches!(protocol.option_value(name), Some(Value::Bool(true)))
}

impl DivideState {
    pub fn role(&self, protocol: &Protocol) -> u32 {
        if self.picking {
            ROLE_SUBCRV
        } else if protocol.step_index == 0 {
            ROLE_SELECT
        } else if self.value.is_none() {
            ROLE_VALUE
        } else {
            ROLE_CURVES
        }
    }

    fn names(protocol: &Protocol) -> Vec<String> {
        match protocol.args.first() {
            Some(crate::protocol::Arg::Names(n)) => n.clone(),
            Some(crate::protocol::Arg::Text(n)) if !n.is_empty() => vec![n.clone()],
            _ => Vec::new(),
        }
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
        let line = match input {
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
            _ => return Err(Error::Unsupported),
        };
        let raw = strip(line);
        let option =
            protocol.has_pending_option() || (!raw.is_empty() && protocol.matches_option(raw, ctx));
        match self.role(protocol) {
            ROLE_CURVES => Err(Error::Unsupported),
            ROLE_SUBCRV if !option => Ok(self.picked(protocol, raw)),
            ROLE_VALUE if !option && !raw.is_empty() => {
                match text::parse_number(raw, ctx.model_unit) {
                    Ok(v) => {
                        self.value = Some(v);
                        Ok(Step::stay(None))
                    }
                    Err(e) => Ok(Step::stay(Some(e))),
                }
            }
            _ => {
                let (step, event) = protocol.feed_text_with_option_event(line, ctx);
                Ok(self.option_event(protocol, step, event))
            }
        }
    }

    /// The SubCrv picker finished (`raw` = the source curve) or gave up (empty).
    fn picked(&mut self, protocol: &mut Protocol, raw: &str) -> Step {
        self.picking = false;
        if raw.is_empty() {
            return Step::stay(None);
        }
        let names = crate::protocol::Arg::Names(vec![raw.to_owned()]);
        if protocol.args.is_empty() {
            protocol.args.push(names);
        } else {
            protocol.args[0] = names;
        }
        protocol.step_index = protocol.step_index.max(1);
        self.subcrv = true;
        Step::stay(None)
    }

    /// MEASURED `DivideCmd.on_mode` / `on_option_set`.
    fn option_event(
        &mut self,
        protocol: &mut Protocol,
        mut step: Step,
        event: Option<OptionEvent>,
    ) -> Step {
        match event {
            Some(OptionEvent::Mode(name)) if name == "Length" || name == "EqualChordLength" => {
                let (mode, label) = if name == "Length" {
                    (Mode::Length, LENGTH_PROMPT)
                } else {
                    (Mode::Chord, CHORD_PROMPT)
                };
                self.mode = mode;
                protocol.set_step_label(1, label.into());
                step.message = Some(format!(
                    "{NAME}: mode is now {name} -- type a value at the next prompt."
                ));
            }
            Some(OptionEvent::Mode(name)) if name == "SubCrv" => {
                if flag(protocol, "Split") {
                    step.message = Some(SPLIT_WITH_SUBCRV.into());
                } else {
                    self.picking = true;
                    step.message = None;
                }
            }
            Some(OptionEvent::Set(name, Value::Bool(true)))
                if name == "Split" && (self.picking || self.subcrv) =>
            {
                protocol.set_option_value("Split", Value::Bool(false));
                step.message = Some(SPLIT_WITH_SUBCRV.into());
            }
            _ => {}
        }
        step
    }

    /// One fed curve, in `names` order; the last one runs the command.
    pub fn feed_curve(&mut self, protocol: &Protocol, curve: CurveData) -> Result<Step, Error> {
        if self.role(protocol) != ROLE_CURVES {
            return Err(Error::Unsupported);
        }
        let names = Self::names(protocol);
        if names.get(self.curves.len()) != Some(&curve.name) {
            return Err(Error::Malformed);
        }
        self.curves.push(curve);
        Ok(if self.curves.len() == names.len() {
            Step::execute()
        } else {
            Step::stay(None)
        })
    }

    /// MEASURED `DivideCmd.execute`: every curve is validated before anything changes.
    pub fn payload(&self, protocol: &Protocol) -> Result<Payload, String> {
        if Self::names(protocol).is_empty() {
            return Err(format!("{NAME}: select one or more curves first"));
        }
        let split = flag(protocol, "Split");
        if split && self.subcrv {
            return Err(SPLIT_WITH_SUBCRV.into());
        }
        let curves: Vec<&CurveData> = self.curves.iter().filter(|c| c.is_curve()).collect();
        if curves.is_empty() {
            return Err(format!(
                "{NAME}: only curves can be divided -- the selection contains no curves"
            ));
        }
        let Some(value) = self.value else {
            return Err(format!("{NAME}: no value given"));
        };
        if self.mode == Mode::Count
            && (value < 1.0 || value != value.trunc() || value > MAX_SEGMENTS)
        {
            return Err(format!(
                "{NAME}: the segment count must be a whole number >= 1 (got {})",
                py_repr_float(value)
            ));
        }
        let delete_remainder = flag(protocol, "DeleteRemainder");
        let mark_ends = flag(protocol, "MarkEnds");
        let mut plans = Vec::with_capacity(curves.len());
        let mut items = 0usize;
        for curve in curves {
            let plan = plan(curve, self.mode, value, split, delete_remainder, mark_ends)
                .map_err(|why| format!("{NAME}: {why}"))?;
            items += plan.items.len() + plan.marks.len();
            if items > MAX_ITEMS {
                return Err(format!("{NAME}: too many division points"));
            }
            plans.push(plan);
        }
        Ok(Payload::CreateDivide(DivideRequest {
            names: plans.iter().map(|p| p.name.clone()).collect(),
            plans,
            split,
            group: flag(protocol, "GroupOutput"),
            remainder_ignored: delete_remainder && !split,
            non_curves: self.curves.iter().filter(|c| !c.is_curve()).count(),
        }))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> DivideSnapshot {
        let mut flags = match self.mode {
            Mode::Count => 0,
            Mode::Length => DIVIDE_LENGTH,
            Mode::Chord => DIVIDE_CHORD,
        };
        for (name, bit) in [
            ("Split", DIVIDE_SPLIT),
            ("DeleteRemainder", DIVIDE_DELETE_REMAINDER),
            ("MarkEnds", DIVIDE_MARK_ENDS),
            ("GroupOutput", DIVIDE_GROUP_OUTPUT),
        ] {
            if flag(protocol, name) {
                flags |= bit;
            }
        }
        if self.subcrv {
            flags |= DIVIDE_SUBCRV;
        }
        if self.value.is_some() {
            flags |= DIVIDE_HAS_VALUE;
        }
        DivideSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            role: self.role(protocol),
            flags,
            curve_count: self.curves.len(),
            value: self.value.unwrap_or(0.0),
            names: Self::names(protocol),
        }
    }
}

/// MEASURED `DivideCmd._stations`: the exact division parameters from the curve's start,
/// the end included when a station lands on it, and whether a shorter last piece is left.
pub fn stations(curve: &CurveData, mode: Mode, value: f64) -> Result<(Vec<f64>, bool), String> {
    let Some(nurbs) = curve.nurbs() else {
        return Err(format!("{} has no NURBS form", curve.name));
    };
    let (t0, t1) = nurbs.domain();
    if mode == Mode::Chord {
        if !value.is_finite() || value <= 0.0 {
            return Err(format!(
                "chord must be positive (got {})",
                py_repr_float(value)
            ));
        }
        return match solve_equal_chord_params(&nurbs, value) {
            Ok((mut params, remainder)) => {
                params.insert(0, t0);
                if !remainder {
                    params.push(t1);
                }
                Ok((params, remainder))
            }
            Err(DIVIDE_CHORD_ERR_ZERO_LENGTH) => Err("the curve has zero length".into()),
            Err(DIVIDE_CHORD_ERR_CHORD_TOO_LONG) => Err(format!(
                "chord ({}) is longer than the curve",
                text::format_g(value)
            )),
            Err(_) => Err(format!(
                "invalid equal-chord divide input (chord={})",
                py_repr_float(value)
            )),
        };
    }
    let table = ArcLengthTable::new(&nurbs).ok_or("the curve could not be measured")?;
    let total = table.total();
    if total <= 1e-12 {
        return Err("the curve has zero length".into());
    }
    let (lengths, remainder): (Vec<f64>, bool) = if mode == Mode::Length {
        let step = value;
        if !step.is_finite() || step <= 0.0 {
            return Err(format!(
                "length must be positive (got {})",
                py_repr_float(value)
            ));
        }
        if step > total + 1e-9 {
            return Err(format!(
                "length ({}) is longer than the curve ({})",
                text::format_g(step),
                text::format_g(total)
            ));
        }
        let count = (total / step + 1e-9).floor();
        if count > MAX_SEGMENTS {
            return Err(format!(
                "length ({}) makes too many points",
                text::format_g(step)
            ));
        }
        let count = count as usize;
        (
            (0..=count).map(|k| k as f64 * step).collect(),
            total - count as f64 * step > 1e-9,
        )
    } else {
        let n = value as usize;
        ((0..=n).map(|k| total * k as f64 / value).collect(), false)
    };
    // Solved to the arc length's own precision, not the model tolerance: a station is a
    // position along the curve, so its spacing must be exact.
    let tol = 1e-12 * total;
    let mut params = Vec::with_capacity(lengths.len());
    for s in lengths {
        params.push(if s <= 0.0 {
            t0
        } else if s >= total - 1e-9 {
            t1
        } else {
            table
                .param_at(&nurbs, s, tol)
                .ok_or("the curve could not be measured")?
        });
    }
    Ok((params, remainder))
}

/// MEASURED `DivideCmd._split_params` / `_point_positions` and the MarkEnds rule.
pub fn plan(
    curve: &CurveData,
    mode: Mode,
    value: f64,
    split: bool,
    delete_remainder: bool,
    mark_ends: bool,
) -> Result<DividePlan, String> {
    let closed = curve.closed();
    // Reference help (Divide): "Click the curve to start measuring from the other end".
    // Length and EqualChordLength measure from the picked end: the stations are solved on
    // the exactly reversed curve and mapped back (`t = a + b - t'`), ascending.
    let from_end =
        curve.picked_near_end() && !closed && mode != Mode::Count && !curve.knots.is_empty();
    let (params, remainder) = if from_end {
        let (a, b) = (curve.knots[0], curve.knots[curve.knots.len() - 1]);
        let (rev, remainder) = stations(&curve.reversed(), mode, value)?;
        (rev.iter().rev().map(|t| a + b - t).collect(), remainder)
    } else {
        stations(curve, mode, value)?
    };
    let nurbs = curve.nurbs().ok_or("the curve has no NURBS form")?;
    let (t0, t1) = nurbs.domain();
    let (items, delete_last) = if split {
        let mut cuts: Vec<f64> = params
            .iter()
            .copied()
            .filter(|&t| t > t0 && t < t1)
            .collect();
        // A closed curve is also cut at its seam, so n cuts give n pieces.
        if closed {
            cuts.insert(0, t0);
        }
        let pieces = if closed { cuts.len() } else { cuts.len() + 1 };
        (
            cuts.iter().map(|&t| [t, 0.0, 0.0]).collect::<Vec<_>>(),
            remainder && delete_remainder && pieces > 1,
        )
    } else {
        (params.iter().map(|&t| nurbs.point(t)).collect(), false)
    };
    let mut marks = Vec::new();
    if mark_ends {
        let ends = if closed {
            vec![nurbs.point(t0)]
        } else {
            vec![nurbs.point(t0), nurbs.point(t1)]
        };
        let placed: &[[f64; 3]] = if split { &[] } else { &items };
        for end in ends {
            if !placed.iter().any(|p| text::dist(end, *p) <= 1e-9) {
                marks.push(end);
            }
        }
    }
    Ok(DividePlan {
        name: curve.name.clone(),
        items,
        marks,
        delete_last,
        remainder_first: from_end,
    })
}

/// MEASURED `DivideCmd.execute`'s result line. `text` is the host's
/// `"<pieces made>"` or `"<pieces made> <group name>"`.
pub fn applied_message(request: &DivideRequest, text: &str) -> Option<String> {
    let mut parts = text.split(' ');
    let pieces_text = parts.next()?;
    let pieces: usize = pieces_text.parse().ok()?;
    let group = parts.next();
    if parts.next().is_some() || pieces_text != pieces.to_string() {
        return None;
    }
    let curves = request.plans.len();
    let marks: usize = request.plans.iter().map(|p| p.marks.len()).sum();
    let points: usize = request.plans.iter().map(|p| p.items.len()).sum();
    let created = if request.split {
        pieces + marks
    } else {
        if pieces != 0 {
            return None;
        }
        points + marks
    };
    let mut msg = if request.split {
        if pieces < curves {
            return None;
        }
        let mut m = format!("Split {curves} curve(s) into {pieces} piece(s)");
        let deleted = request.plans.iter().filter(|p| p.delete_last).count();
        if deleted > 0 {
            m += &format!("; deleted the shorter remainder piece of {deleted} curve(s)");
        }
        if marks > 0 {
            m += &format!("; marked {marks} end point(s)");
        }
        m
    } else {
        format!("Placed {created} point(s) on {curves} curve(s)")
    };
    if request.remainder_ignored {
        msg += " (DeleteRemainder applies only with Split=Yes)";
    }
    match group {
        Some(name) if request.group && created > 0 && !name.is_empty() => {
            msg += &format!("; grouped {created} object(s) as {name}");
        }
        None if !(request.group && created > 0) => {}
        _ => return None,
    }
    if request.non_curves > 0 {
        msg += &format!(" ({} non-curve(s) skipped)", request.non_curves);
    }
    Some(msg)
}
