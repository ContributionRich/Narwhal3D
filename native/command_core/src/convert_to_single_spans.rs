//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ConvertToSingleSpans` (#1287): rebuild each selected multi-span NURBS curve as
//! ONE single-span Bezier-form curve of the same degree, within a stated tolerance,
//! and report the measured deviation.
//!
//! Flow: an `ObjectsMulti` step ("Select curves to convert:"), then a tolerance
//! step whose Enter keeps the default; the host then feeds every selected curve's
//! exact NURBS form (`nc_session_feed_curve`) and the command plans its effect on
//! the last one. All computation is `narwhal_pure_core::single_span` on the exact
//! curve:
//!
//! * a curve that already has one span is left exactly as it is and reported;
//! * a multi-span curve is least-squares fitted to one Bezier of the same degree
//!   with both ends pinned, and the maximum same-parameter deviation measured;
//! * a curve whose best deviation exceeds the tolerance refuses the whole run by
//!   name, with the best deviation, and changes nothing;
//! * otherwise the effect carries each replacement curve (`JOIN_MERGE`) so the
//!   host swaps it in place in ONE Undo record.
//!
//! The host performs the document edit and acknowledges it; nothing here touches
//! the document.

use crate::curve_input::CurveData;
use crate::curve_output::{OutputCurve, JOIN_MERGE, KIND_NURBS};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{strip, Arg, Context, Descriptor, Protocol, Step, StepKind};
use crate::text;
use narwhal_pure_core::single_span::{convert_to_single_span, SingleSpanError, MIN_VERIFY_SAMPLES};
use std::sync::{Arc, OnceLock};

pub const NAME: &str = "ConvertToSingleSpans";

/// The curve selection prompt.
pub const SELECT: &str = "Select curves to convert:";

/// The tolerance prompt; Enter keeps [`DEFAULT_TOLERANCE`].
pub const TOLERANCE_PROMPT: &str = "Tolerance <0.001>:";

/// OURS: the default tolerance in model units (the document tolerance default).
pub const DEFAULT_TOLERANCE: f64 = 1e-3;

/// OURS: most curves one run converts.
pub const MAX_CURVES: usize = 65_536;

/// `NcConvertToSingleSpansState.role`.
pub const ROLE_SELECT: u32 = 0;
/// The tolerance step: a number, or Enter for the default.
pub const ROLE_TOLERANCE: u32 = 1;
/// Feed every selected object's exact NURBS form, in `names` order.
pub const ROLE_CURVES: u32 = 2;

/// One run's planned document change.
#[derive(Clone, Debug, PartialEq)]
pub struct ConvertToSingleSpansRequest {
    /// The converted curves (their source names), in selection order.
    pub names: Vec<String>,
    /// The exact replacement curve of each name: `JOIN_MERGE`, same degree.
    pub curves: Vec<OutputCurve>,
    /// The measured maximum deviation of each replacement, parallel to `names`.
    pub deviations: Vec<f64>,
    /// Curves already in single-span form, left exactly as they are.
    pub unchanged: Vec<String>,
    /// Selected objects that are not curves (nothing to convert).
    pub non_curves: usize,
}

impl ConvertToSingleSpansRequest {
    /// `[converted, unchanged, non_curves]`, then `[deviation, 0, 0]` per converted curve.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mut rows = vec![[
            self.names.len() as f64,
            self.unchanged.len() as f64,
            self.non_curves as f64,
        ]];
        rows.extend(self.deviations.iter().map(|&d| [d, 0.0, 0.0]));
        rows
    }

    /// Largest measured deviation of the run (0 with no conversion).
    pub fn iter_max_deviation(&self) -> f64 {
        self.deviations.iter().copied().fold(0.0, f64::max)
    }
}

/// Read-only snapshot of live session state.
#[derive(Clone, Debug, PartialEq)]
pub struct ConvertToSingleSpansSnapshot {
    pub step_index: usize,
    pub step_count: usize,
    pub role: u32,
    pub curve_count: usize,
    pub names: Vec<String>,
    pub tolerance: f64,
}

pub fn descriptor() -> Arc<Descriptor> {
    static D: OnceLock<Arc<Descriptor>> = OnceLock::new();
    D.get_or_init(|| {
        Arc::new(Descriptor {
            name: NAME.into(),
            steps: vec![
                (SELECT.into(), StepKind::ObjectsMulti),
                (TOLERANCE_PROMPT.into(), StepKind::Number),
            ],
            variable_points: false,
            options: Vec::new(),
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
pub struct ConvertToSingleSpansState {
    /// The tolerance typed at its step; None until one is stated or Enter keeps the default.
    tolerance: Option<f64>,
    /// Fed curves, in `names` order.
    curves: Vec<CurveData>,
}

impl ConvertToSingleSpansState {
    pub fn role(&self, protocol: &Protocol) -> u32 {
        if protocol.step_index == 0 {
            ROLE_SELECT
        } else if self.tolerance.is_none() {
            ROLE_TOLERANCE
        } else {
            ROLE_CURVES
        }
    }

    fn names(protocol: &Protocol) -> Vec<String> {
        match protocol.args.first() {
            Some(Arg::Names(n)) => n.clone(),
            Some(Arg::Text(n)) if !n.is_empty() => vec![n.clone()],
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
        match self.role(protocol) {
            ROLE_TOLERANCE => Ok(self.take_tolerance(protocol, raw, ctx)),
            // The curves themselves arrive through `feed_curve`.
            ROLE_CURVES => Err(Error::Unsupported),
            _ => Ok(protocol.feed_text(line, ctx)),
        }
    }

    /// The tolerance step: a positive number, or Enter to keep the default. The step
    /// never advances the protocol; the host feeds the curves once a value is stated,
    /// and the last fed curve executes.
    fn take_tolerance(&mut self, _protocol: &Protocol, raw: &str, ctx: &Context<'_>) -> Step {
        if raw.is_empty() {
            self.tolerance.get_or_insert(DEFAULT_TOLERANCE);
            return Step::stay(None);
        }
        match text::parse_number(raw, ctx.model_unit) {
            Ok(v) if v.is_finite() && v > 0.0 => {
                self.tolerance = Some(v);
                Step::stay(None)
            }
            Ok(_) => Step::stay(Some(format!("{NAME}: Tolerance must be a positive number"))),
            Err(_) => Step::stay(Some(format!("{NAME}: {} is not a number", text::repr(raw)))),
        }
    }

    /// One fed curve, in `names` order; the last one runs the command.
    pub fn feed_curve(&mut self, protocol: &Protocol, curve: CurveData) -> Result<Step, Error> {
        if self.role(protocol) != ROLE_CURVES {
            return Err(Error::Unsupported);
        }
        let names = Self::names(protocol);
        if self.curves.len() >= names.len() || self.curves.len() >= MAX_CURVES {
            return Err(Error::Malformed);
        }
        if names[self.curves.len()] != curve.name {
            return Err(Error::Malformed);
        }
        self.curves.push(curve);
        Ok(if self.curves.len() == names.len() {
            Step::execute()
        } else {
            Step::stay(None)
        })
    }

    /// Plans the conversion of every fed curve. Every refusal names the curve.
    pub fn payload(&self, protocol: &Protocol) -> Result<Payload, String> {
        let selected = Self::names(protocol);
        if selected.is_empty() {
            return Err(format!("{NAME}: select one or more curves first"));
        }
        let tolerance = self.tolerance.unwrap_or(DEFAULT_TOLERANCE);
        let curves: Vec<&CurveData> = self.curves.iter().filter(|c| c.is_curve()).collect();
        if curves.is_empty() {
            return Err(format!(
                "{NAME}: only curves can be converted -- the selection contains no curves"
            ));
        }
        let mut names = Vec::new();
        let mut out = Vec::new();
        let mut deviations = Vec::new();
        let mut unchanged = Vec::new();
        for curve in curves {
            let nurbs = curve
                .nurbs()
                .ok_or_else(|| format!("{NAME}: {} has no NURBS form", curve.name))?;
            let (degree, knots) = nurbs.degree_and_knots();
            match convert_to_single_span(degree, knots, &curve.cvs, tolerance, MIN_VERIFY_SAMPLES) {
                Ok(fit) if fit.unchanged => unchanged.push(curve.name.clone()),
                Ok(fit) => {
                    let replacement = OutputCurve::new(
                        KIND_NURBS,
                        JOIN_MERGE,
                        0,
                        fit.degree as u32,
                        fit.rational,
                        &fit.knots,
                        &fit.cvs,
                    )
                    .map_err(|why| format!("{NAME}: {}: {}", curve.name, why.message()))?;
                    names.push(curve.name.clone());
                    out.push(replacement);
                    deviations.push(fit.max_deviation);
                }
                Err(SingleSpanError::ToleranceNotMet { best_deviation }) => {
                    return Err(format!(
                        "{NAME}: {} cannot be rebuilt as one span within tolerance {} (best deviation {})",
                        curve.name,
                        text::format_g(tolerance),
                        text::format_g(best_deviation)
                    ))
                }
                Err(SingleSpanError::InvalidInput) => {
                    return Err(format!("{NAME}: {} has invalid NURBS data", curve.name))
                }
                Err(SingleSpanError::SolveFailed) => {
                    return Err(format!(
                        "{NAME}: {} could not be fitted as one span",
                        curve.name
                    ))
                }
            }
        }
        if names.is_empty() {
            let mut names = unchanged.join(", ");
            if names.is_empty() {
                names = selected.join(", ");
            }
            return Err(format!(
                "{NAME}: {names} already single span -- nothing to convert"
            ));
        }
        Ok(Payload::ConvertToSingleSpans(ConvertToSingleSpansRequest {
            names,
            curves: out,
            deviations,
            unchanged,
            non_curves: self.curves.iter().filter(|c| !c.is_curve()).count(),
        }))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> ConvertToSingleSpansSnapshot {
        ConvertToSingleSpansSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            role: self.role(protocol),
            curve_count: self.curves.len(),
            names: Self::names(protocol),
            tolerance: self.tolerance.unwrap_or(DEFAULT_TOLERANCE),
        }
    }
}

/// The host's APPLIED text is the number of replaced curves.
pub fn applied_message(request: &ConvertToSingleSpansRequest, text: &str) -> Option<String> {
    let count: usize = text.parse().ok()?;
    if text != count.to_string() || count != request.names.len() {
        return None;
    }
    let max = request.iter_max_deviation();
    let mut msg = format!(
        "Converted {count} curve(s) to single span (max deviation {})",
        text::format_g(max)
    );
    if !request.unchanged.is_empty() {
        msg += &format!("; {} curve(s) already single span", request.unchanged.len());
    }
    if request.non_curves > 0 {
        msg += &format!("; skipped {} non-curve object(s)", request.non_curves);
    }
    Some(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CPlane, Next};

    /// A genuinely wavy cubic chain with four spans (knots 0..4).
    fn four_span_cubic(name: &str) -> CurveData {
        let knots = [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0];
        let cvs = [
            0.0, 0.0, 0.0, 1.0, 1.0, 4.0, 0.0, 1.0, 2.0, -2.0, 0.0, 1.0, 3.0, 5.0, 0.0, 1.0, 4.0,
            -1.0, 0.0, 1.0, 5.0, 3.0, 0.0, 1.0, 6.0, 0.0, 0.0, 1.0,
        ];
        CurveData::new(name, 0, 3, 0, &knots, &cvs).unwrap()
    }

    fn ctx() -> Context<'static> {
        Context {
            cplane: CPlane::WORLD_TOP,
            model_unit: "Millimeters",
            selection: &[],
        }
    }

    /// Selects `names`, then states `tolerance` ("": Enter keeps the default).
    fn drive_to_curves(names: &[&str], tolerance: &str) -> (ConvertToSingleSpansState, Protocol) {
        let mut state = ConvertToSingleSpansState::default();
        let mut protocol = Protocol::new(descriptor());
        let ctx = ctx();
        protocol.begin(&ctx);
        for name in names {
            protocol.feed_text(name, &ctx);
        }
        protocol.feed_text("", &ctx);
        assert_eq!(state.role(&protocol), ROLE_TOLERANCE);
        let step = state
            .feed(&mut protocol, Input::Text(tolerance), &ctx)
            .unwrap();
        assert!(step.message.is_none(), "{:?}", step.message);
        assert_eq!(state.role(&protocol), ROLE_CURVES);
        (state, protocol)
    }

    #[test]
    fn applied_message_prints_the_max_deviation() {
        let request = ConvertToSingleSpansRequest {
            names: vec!["c".into()],
            curves: Vec::new(),
            deviations: vec![0.00025],
            unchanged: vec!["d".into()],
            non_curves: 1,
        };
        let msg = applied_message(&request, "1").unwrap();
        assert!(msg.contains("max deviation 0.00025"), "{msg}");
        assert!(msg.contains("already single span"), "{msg}");
        assert!(msg.contains("skipped 1 non-curve"), "{msg}");
        // A count that does not match the request is refused, not trusted.
        assert_eq!(applied_message(&request, "2"), None);
        assert_eq!(applied_message(&request, "x"), None);
    }

    #[test]
    fn rows_carry_the_counts_and_each_deviation() {
        let request = ConvertToSingleSpansRequest {
            names: vec!["c".into(), "e".into()],
            curves: Vec::new(),
            deviations: vec![0.5, 0.25],
            unchanged: vec!["d".into()],
            non_curves: 0,
        };
        assert_eq!(
            request.rows(),
            vec![[2.0, 1.0, 0.0], [0.5, 0.0, 0.0], [0.25, 0.0, 0.0]]
        );
    }

    #[test]
    fn four_span_cubic_plans_one_replacement_curve_with_its_deviation() {
        let (mut state, protocol) = drive_to_curves(&["c"], "10");
        let step = state.feed_curve(&protocol, four_span_cubic("c")).unwrap();
        assert_eq!(step.next, Next::Execute);
        let Payload::ConvertToSingleSpans(request) = state.payload(&protocol).unwrap() else {
            panic!("wrong payload");
        };
        assert_eq!(request.names, ["c"]);
        assert_eq!(request.curves.len(), 1);
        assert_eq!(request.curves[0].degree(), 3, "the same degree");
        assert_eq!(request.curves[0].cvs().len() / 4, 4, "degree + 1 CVs");
        assert!(
            request.deviations[0] > 0.0 && request.deviations[0].is_finite(),
            "{:?}",
            request.deviations
        );
        assert!(request.unchanged.is_empty());
    }

    #[test]
    fn enter_keeps_the_default_tolerance() {
        let (state, _protocol) = drive_to_curves(&["c"], "");
        assert_eq!(state.tolerance, Some(DEFAULT_TOLERANCE));
    }

    #[test]
    fn an_already_single_span_curve_reports_and_plans_nothing() {
        let line = CurveData::new(
            "l",
            0,
            1,
            0,
            &[0.0, 1.0],
            &[0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0],
        )
        .unwrap();
        let (mut state, protocol) = drive_to_curves(&["l"], "");
        state.feed_curve(&protocol, line).unwrap();
        match state.payload(&protocol) {
            Err(reason) => assert!(reason.contains("already single span"), "{reason}"),
            other => panic!("expected a no-op message, got {other:?}"),
        }
    }

    #[test]
    fn a_tight_tolerance_refuses_by_name_with_the_best_deviation() {
        let (mut state, protocol) = drive_to_curves(&["c"], "1e-12");
        state.feed_curve(&protocol, four_span_cubic("c")).unwrap();
        match state.payload(&protocol) {
            Err(reason) => {
                assert!(reason.starts_with("ConvertToSingleSpans: c "), "{reason}");
                assert!(reason.contains("best deviation"), "{reason}");
            }
            other => panic!("expected a tolerance refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_non_positive_tolerance_is_refused_at_its_step() {
        let mut state = ConvertToSingleSpansState::default();
        let mut protocol = Protocol::new(descriptor());
        let ctx = ctx();
        protocol.begin(&ctx);
        protocol.feed_text("c", &ctx);
        protocol.feed_text("", &ctx);
        let step = state.feed(&mut protocol, Input::Text("-1"), &ctx).unwrap();
        assert!(step.message.is_some_and(|m| m.contains("positive number")));
        assert_eq!(state.role(&protocol), ROLE_TOLERANCE, "still asking");
    }

    #[test]
    fn a_curve_out_of_order_is_malformed() {
        let (mut state, protocol) = drive_to_curves(&["c", "d"], "");
        assert_eq!(
            state.feed_curve(&protocol, four_span_cubic("d")),
            Err(Error::Malformed)
        );
    }
}
