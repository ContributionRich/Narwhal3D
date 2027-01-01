//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `CrvDeviation`: report minimum and maximum deviation between two curves, with
//! overlap endpoints and display markers until Enter.
//!
//! Prompt flow: select two curves (with `SubCrv` option at either curve prompt), feed
//! both curves' exact NURBS forms via `nc_session_feed_curve`, compute exact overlap
//! intervals and min/max deviations in `narwhal_pure_core::crv_deviation`, report
//! results and expose marker coordinates in `CrvDeviationSnapshot` while staying
//! open until Enter (or Cancel at any prompt with zero document changes).

use crate::curve_input::CurveData;
use crate::engine::{Error, Input};
use crate::protocol::{
    strip, Arg, Context, Descriptor, OptionEvent, OptionKind, OptionSpec, Protocol, Step, StepKind,
};
use crate::text;
use narwhal_pure_core::crv_deviation::{
    compute_crv_deviation, CrvDeviationResult, OverlapInterval,
};
use std::sync::{Arc, OnceLock};

pub const NAME: &str = "CrvDeviation";
pub const FIRST_PROMPT: &str = "Select first curve:";
pub const SECOND_PROMPT: &str = "Select second curve:";
pub const SHOWING_PROMPT: &str = "Press Enter to clear deviation markers:";

/// `NcCrvDeviationState.role`.
pub const ROLE_FIRST: u32 = 0;
pub const ROLE_SECOND: u32 = 1;
/// Feed both selected curves with `nc_session_feed_curve`, in `names` order.
pub const ROLE_CURVES: u32 = 2;
/// Host's `SubCrv` picker is running: feed the source curve name when finished,
/// Enter when aborted, Cancel to cancel.
pub const ROLE_SUBCRV: u32 = 3;
/// Deviation computed and markers active until Enter or Cancel.
pub const ROLE_SHOWING: u32 = 4;

/// `NcCrvDeviationState.flags`.
pub const CRV_DEV_SUBCRV_ACTIVE: u32 = 1;
pub const CRV_DEV_SUBCRV_FIRST: u32 = 2;
pub const CRV_DEV_SUBCRV_SECOND: u32 = 4;
pub const CRV_DEV_HAS_RESULT: u32 = 8;

/// Read-only snapshot of live `CrvDeviation` session state.
#[derive(Clone, Debug, PartialEq)]
pub struct CrvDeviationSnapshot {
    pub step_index: usize,
    pub step_count: usize,
    pub role: u32,
    pub flags: u32,
    pub curve_count: usize,
    pub names: Vec<String>,
    pub min_distance: f64,
    pub max_distance: f64,
    pub intervals: Vec<OverlapInterval>,
}

pub fn descriptor() -> Arc<Descriptor> {
    static CRV_DEVIATION: OnceLock<Arc<Descriptor>> = OnceLock::new();
    CRV_DEVIATION
        .get_or_init(|| {
            Arc::new(Descriptor {
                name: NAME.into(),
                steps: vec![
                    (FIRST_PROMPT.into(), StepKind::Objects),
                    (SECOND_PROMPT.into(), StepKind::Objects),
                    (SHOWING_PROMPT.into(), StepKind::Text),
                ],
                variable_points: false,
                options: vec![OptionSpec {
                    name: "SubCrv".into(),
                    kind: OptionKind::Mode,
                    default: None,
                }],
                preselect_names: 2,
                cancel_on_empty_set: true,
                silent_empty_cancel: false,
                mode_switches: Vec::new(),
                step_options: vec![vec![0], vec![0], Vec::new()],
            })
        })
        .clone()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CrvDeviationState {
    picking: bool,
    subcrv_first: bool,
    subcrv_second: bool,
    showing: bool,
    curve_revision: Option<u64>,
    curves: Vec<CurveData>,
    result: Option<CrvDeviationResult>,
}

fn format_dist(d: f64) -> String {
    let clean = if d.abs() < 1e-13 { 0.0 } else { d };
    text::format_num(clean)
}

fn format_pt(p: [f64; 3]) -> String {
    let clean = |v: f64| if v.abs() < 1e-13 { 0.0 } else { v };
    format!(
        "{},{},{}",
        text::format_num(clean(p[0])),
        text::format_num(clean(p[1])),
        text::format_num(clean(p[2]))
    )
}

pub fn format_report(result: &CrvDeviationResult) -> String {
    let count = result.intervals.len();
    if count == 0 {
        return format!("{NAME}: curves do not overlap");
    }
    let mut lines = Vec::with_capacity(count);
    for (idx, iv) in result.intervals.iter().enumerate() {
        let prefix = if count > 1 {
            format!("Overlap {}/{count}: ", idx + 1)
        } else {
            String::new()
        };
        lines.push(format!(
            "{prefix}Minimum deviation = {} at ({} -> {}); Maximum deviation = {} at ({} -> {}); Overlap: ({}) to ({}) on the first curve, ({}) to ({}) on the second",
            format_dist(iv.min_distance),
            format_pt(iv.min_a),
            format_pt(iv.min_b),
            format_dist(iv.max_distance),
            format_pt(iv.max_a),
            format_pt(iv.max_b),
            format_pt(iv.start_a),
            format_pt(iv.end_a),
            format_pt(iv.start_b),
            format_pt(iv.end_b),
        ));
    }
    let joined = lines.join("\n");
    if joined.len() <= crate::engine::MAX_TEXT {
        joined
    } else {
        // Bound reply text below MAX_TEXT on many-interval pathological inputs.
        let min_d = result.min_distance.unwrap_or(0.0);
        let max_d = result.max_distance.unwrap_or(0.0);
        format!(
            "{count} overlap interval(s): Minimum deviation = {}; Maximum deviation = {}",
            format_dist(min_d),
            format_dist(max_d)
        )
    }
}

impl CrvDeviationState {
    pub fn role(&self, protocol: &Protocol) -> u32 {
        if self.picking {
            ROLE_SUBCRV
        } else if self.showing {
            ROLE_SHOWING
        } else if protocol.step_index == 0 {
            ROLE_FIRST
        } else if protocol.step_index == 1 {
            ROLE_SECOND
        } else {
            ROLE_CURVES
        }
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
        let line = match input {
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
            _ => return Err(Error::Unsupported),
        };
        let raw = strip(line);
        match self.role(protocol) {
            ROLE_CURVES => Err(Error::Unsupported),
            ROLE_SHOWING => {
                if raw.is_empty() {
                    Ok(Step::done(None))
                } else {
                    Ok(Step::stay(Some(format!(
                        "{NAME}: press Enter to clear deviation markers"
                    ))))
                }
            }
            ROLE_SUBCRV => Ok(self.picked(protocol, raw)),
            ROLE_FIRST | ROLE_SECOND => {
                let option = protocol.has_pending_option()
                    || (!raw.is_empty() && protocol.matches_option(raw, ctx));
                if !option && raw.is_empty() && ctx.selection.is_empty() {
                    return Ok(Step::finish(Some(format!("{NAME} cancelled"))));
                }
                let was_first = self.role(protocol) == ROLE_FIRST;
                let (step, event) = protocol.feed_text_with_option_event(line, ctx);
                let mut out = self.option_event(step, event);
                if was_first && protocol.step_index == 1 && !self.picking {
                    out.clear_selection = true;
                }
                Ok(out)
            }
            _ => Err(Error::Malformed),
        }
    }

    fn picked(&mut self, protocol: &mut Protocol, raw: &str) -> Step {
        self.picking = false;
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
        if was_first && protocol.step_index == 1 {
            step.clear_selection = true;
        }
        step
    }

    fn option_event(&mut self, mut step: Step, event: Option<OptionEvent>) -> Step {
        if let Some(OptionEvent::Mode(name)) = event {
            if name == "SubCrv" {
                self.picking = true;
                step.message = None;
            }
        }
        step
    }

    /// One fed curve, in `[first, second]` order at a consistent document revision;
    /// the second computes exact deviation.
    pub fn feed_curve(
        &mut self,
        protocol: &Protocol,
        revision: u64,
        curve: CurveData,
    ) -> Result<Step, Error> {
        if self.role(protocol) != ROLE_CURVES {
            return Err(Error::Unsupported);
        }
        if let Some(expected_rev) = self.curve_revision {
            if revision != expected_rev {
                return Err(Error::Stale);
            }
        }
        let names = Self::names(protocol);
        if names.get(self.curves.len()) != Some(&curve.name) {
            return Err(Error::Malformed);
        }
        if self.curves.is_empty() {
            self.curve_revision = Some(revision);
        }
        self.curves.push(curve);
        if self.curves.len() < 2 {
            return Ok(Step::stay(None));
        }
        let (Some(ca), Some(cb)) = (self.curves.first(), self.curves.get(1)) else {
            return Err(Error::Malformed);
        };
        if !ca.is_curve() {
            return Ok(Step::finish(Some(format!(
                "{NAME}: {} is not a curve",
                ca.name
            ))));
        }
        if !cb.is_curve() {
            return Ok(Step::finish(Some(format!(
                "{NAME}: {} is not a curve",
                cb.name
            ))));
        }
        let Some(na) = ca.nurbs() else {
            return Ok(Step::finish(Some(format!(
                "{NAME}: {} has no NURBS form",
                ca.name
            ))));
        };
        let Some(nb) = cb.nurbs() else {
            return Ok(Step::finish(Some(format!(
                "{NAME}: {} has no NURBS form",
                cb.name
            ))));
        };
        match compute_crv_deviation(&na, ca.closed(), &nb, cb.closed()) {
            Ok(res) => {
                let msg = format_report(&res);
                if res.intervals.is_empty() {
                    Ok(Step::done(Some(msg)))
                } else {
                    self.result = Some(res);
                    self.showing = true;
                    Ok(Step::stay(Some(msg)))
                }
            }
            Err(err) => Ok(Step::finish(Some(format!("{NAME}: {}", err.message())))),
        }
    }

    pub fn snapshot(&self, protocol: &Protocol) -> CrvDeviationSnapshot {
        let mut flags = 0u32;
        if self.picking {
            flags |= CRV_DEV_SUBCRV_ACTIVE;
        }
        if self.subcrv_first {
            flags |= CRV_DEV_SUBCRV_FIRST;
        }
        if self.subcrv_second {
            flags |= CRV_DEV_SUBCRV_SECOND;
        }
        if self.result.is_some() {
            flags |= CRV_DEV_HAS_RESULT;
        }
        let (min_distance, max_distance, intervals) = match &self.result {
            Some(res) => (
                res.min_distance.unwrap_or(0.0),
                res.max_distance.unwrap_or(0.0),
                res.intervals.clone(),
            ),
            None => (0.0, 0.0, Vec::new()),
        };
        CrvDeviationSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            role: self.role(protocol),
            flags,
            curve_count: self.curves.len(),
            names: Self::names(protocol),
            min_distance,
            max_distance,
            intervals,
        }
    }
}
