//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ConvertToSingleSpans` (#1287): split each selected multi-span NURBS curve into
//! its exact single-span Bezier pieces by knot insertion, keeping the input curve
//! unless `DeleteInput` is set.
//!
//! Flow: one `ObjectsMulti` step ("Select curves to convert:") with the
//! `DeleteInput` option; the host then feeds every selected curve's exact NURBS form
//! (`nc_session_feed_curve`) and the command plans its effect on the last one. All
//! computation is `narwhal_pure_core::single_span` on the exact curve:
//!
//! * a curve that already has one span is left exactly as it is and reported;
//! * a multi-span curve is split at every interior knot (each inserted to
//!   multiplicity `degree`), so every output is one clamped Bezier of the same
//!   degree -- the same geometry, exactly, never a fit;
//! * the effect carries every piece (`JOIN_NEW`) grouped per source curve, so the
//!   host adds them in ONE Undo record and deletes the inputs only when
//!   `DeleteInput=Yes`.
//!
//! The host performs the document edit and acknowledges it; nothing here touches
//! the document.

use crate::curve_input::CurveData;
use crate::curve_output::{OutputCurve, JOIN_NEW, KIND_NURBS};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    Arg, Context, Descriptor, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use narwhal_pure_core::single_span::{convert_to_single_spans, SingleSpanError};
use std::sync::{Arc, OnceLock};

pub const NAME: &str = "ConvertToSingleSpans";

/// The curve selection prompt.
pub const SELECT: &str = "Select curves to convert:";

/// OURS: most curves one run converts.
pub const MAX_CURVES: usize = 65_536;

/// `NcConvertToSingleSpansState.role`.
pub const ROLE_SELECT: u32 = 0;
/// Feed every selected object's exact NURBS form, in `names` order.
pub const ROLE_CURVES: u32 = 1;

/// One run's planned document change.
#[derive(Clone, Debug, PartialEq)]
pub struct ConvertToSingleSpansRequest {
    /// The converted curves (their source names), in selection order.
    pub names: Vec<String>,
    /// Every single-span piece, grouped by name: `spans[k]` pieces of `names[k]`.
    pub curves: Vec<OutputCurve>,
    /// Pieces made from each name, parallel to `names`; sums to `curves.len()`.
    pub spans: Vec<usize>,
    /// `DeleteInput=Yes`: the host removes each source curve after adding its pieces.
    pub delete_input: bool,
    /// Curves already in single-span form, left exactly as they are.
    pub unchanged: Vec<String>,
    /// Selected objects that are not curves (nothing to convert).
    pub non_curves: usize,
}

impl ConvertToSingleSpansRequest {
    /// `[converted, unchanged, non_curves]`, then `[pieces, 0, 0]` per converted curve.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mut rows = vec![[
            self.names.len() as f64,
            self.unchanged.len() as f64,
            self.non_curves as f64,
        ]];
        rows.extend(self.spans.iter().map(|&n| [n as f64, 0.0, 0.0]));
        rows
    }

    /// Total single-span pieces the run makes.
    pub fn span_count(&self) -> usize {
        self.spans.iter().sum()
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
}

pub fn descriptor() -> Arc<Descriptor> {
    static D: OnceLock<Arc<Descriptor>> = OnceLock::new();
    D.get_or_init(|| {
        Arc::new(Descriptor {
            name: NAME.into(),
            steps: vec![(SELECT.into(), StepKind::ObjectsMulti)],
            variable_points: false,
            options: vec![OptionSpec {
                name: "DeleteInput".into(),
                kind: OptionKind::Toggle,
                default: Some(Value::Bool(false)),
            }],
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
    /// Fed curves, in `names` order.
    curves: Vec<CurveData>,
}

impl ConvertToSingleSpansState {
    pub fn role(&self, protocol: &Protocol) -> u32 {
        if protocol.step_index == 0 {
            ROLE_SELECT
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
        match self.role(protocol) {
            // The curves themselves arrive through `feed_curve`.
            ROLE_CURVES => Err(Error::Unsupported),
            _ => {
                let step = protocol.feed_text(line, ctx);
                // The selection step is the only step: the session stays open to receive
                // each selected curve's exact NURBS form before it executes.
                Ok(if step.next == crate::protocol::Next::Execute {
                    Step {
                        clear_selection: step.clear_selection,
                        ..Step::stay(None)
                    }
                } else {
                    step
                })
            }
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

    /// Plans the split of every fed curve. Every refusal names the curve.
    pub fn payload(&self, protocol: &Protocol) -> Result<Payload, String> {
        let selected = Self::names(protocol);
        if selected.is_empty() {
            return Err(format!("{NAME}: select one or more curves first"));
        }
        let delete_input = matches!(
            protocol.option_value("DeleteInput"),
            Some(Value::Bool(true))
        );
        let curves: Vec<&CurveData> = self.curves.iter().filter(|c| c.is_curve()).collect();
        if curves.is_empty() {
            return Err(format!(
                "{NAME}: only curves can be converted -- the selection contains no curves"
            ));
        }
        let mut names = Vec::new();
        let mut out = Vec::new();
        let mut spans = Vec::new();
        let mut unchanged = Vec::new();
        for curve in curves {
            let nurbs = curve
                .nurbs()
                .ok_or_else(|| format!("{NAME}: {} has no NURBS form", curve.name))?;
            let (degree, knots) = nurbs.degree_and_knots();
            match convert_to_single_spans(degree, knots, &curve.cvs) {
                Ok(pieces) if pieces.len() == 1 && pieces[0].unchanged => {
                    unchanged.push(curve.name.clone())
                }
                Ok(pieces) => {
                    for piece in &pieces {
                        let single = OutputCurve::new(
                            KIND_NURBS,
                            JOIN_NEW,
                            0,
                            piece.degree as u32,
                            piece.rational,
                            &piece.knots,
                            &piece.cvs,
                        )
                        .map_err(|why| format!("{NAME}: {}: {}", curve.name, why.message()))?;
                        out.push(single);
                    }
                    names.push(curve.name.clone());
                    spans.push(pieces.len());
                }
                Err(SingleSpanError::InvalidInput) => {
                    return Err(format!("{NAME}: {} has invalid NURBS data", curve.name))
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
            spans,
            delete_input,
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
        }
    }
}

/// The host's APPLIED text is the number of source curves converted.
pub fn applied_message(request: &ConvertToSingleSpansRequest, text: &str) -> Option<String> {
    let count: usize = text.parse().ok()?;
    if text != count.to_string() || count != request.names.len() {
        return None;
    }
    let mut msg = format!(
        "Converted {count} curve(s) into {} single-span curve(s); input {}",
        request.span_count(),
        if request.delete_input {
            "deleted"
        } else {
            "kept"
        }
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

    /// Selects `names` at the one step.
    fn drive_to_curves(names: &[&str]) -> (ConvertToSingleSpansState, Protocol) {
        let state = ConvertToSingleSpansState::default();
        let mut protocol = Protocol::new(descriptor());
        let ctx = ctx();
        protocol.begin(&ctx);
        for name in names {
            protocol.feed_text(name, &ctx);
        }
        protocol.feed_text("", &ctx);
        assert_eq!(state.role(&protocol), ROLE_CURVES);
        (state, protocol)
    }

    #[test]
    fn applied_message_prints_the_span_count() {
        let request = ConvertToSingleSpansRequest {
            names: vec!["c".into()],
            curves: Vec::new(),
            spans: vec![4],
            delete_input: false,
            unchanged: vec!["d".into()],
            non_curves: 1,
        };
        let msg = applied_message(&request, "1").unwrap();
        assert!(msg.contains("into 4 single-span curve(s)"), "{msg}");
        assert!(msg.contains("input kept"), "{msg}");
        assert!(msg.contains("already single span"), "{msg}");
        assert!(msg.contains("skipped 1 non-curve"), "{msg}");
        // A count that does not match the request is refused, not trusted.
        assert_eq!(applied_message(&request, "2"), None);
        assert_eq!(applied_message(&request, "x"), None);
    }

    #[test]
    fn rows_carry_the_counts_and_each_span_count() {
        let request = ConvertToSingleSpansRequest {
            names: vec!["c".into(), "e".into()],
            curves: Vec::new(),
            spans: vec![3, 2],
            delete_input: true,
            unchanged: vec!["d".into()],
            non_curves: 0,
        };
        assert_eq!(
            request.rows(),
            vec![[2.0, 1.0, 0.0], [3.0, 0.0, 0.0], [2.0, 0.0, 0.0]]
        );
        assert_eq!(request.span_count(), 5);
    }

    #[test]
    fn four_span_cubic_plans_four_single_span_curves() {
        let (mut state, protocol) = drive_to_curves(&["c"]);
        let step = state.feed_curve(&protocol, four_span_cubic("c")).unwrap();
        assert_eq!(step.next, Next::Execute);
        let Payload::ConvertToSingleSpans(request) = state.payload(&protocol).unwrap() else {
            panic!("wrong payload");
        };
        assert_eq!(request.names, ["c"]);
        assert_eq!(request.spans, [4]);
        assert_eq!(request.curves.len(), 4);
        assert!(!request.delete_input);
        for c in &request.curves {
            assert_eq!(c.degree(), 3, "the same degree");
            assert_eq!(c.cvs().len() / 4, 4, "degree + 1 CVs");
        }
        assert!(request.unchanged.is_empty());
    }

    #[test]
    fn delete_input_toggles_from_the_step() {
        let mut state = ConvertToSingleSpansState::default();
        let mut protocol = Protocol::new(descriptor());
        let ctx = ctx();
        protocol.begin(&ctx);
        let step = state
            .feed(&mut protocol, Input::Text("DeleteInput"), &ctx)
            .unwrap();
        assert!(step.message.is_some());
        assert_eq!(
            protocol.option_value("DeleteInput"),
            Some(&Value::Bool(true))
        );
        // Toggling again returns to the default.
        state
            .feed(&mut protocol, Input::Text("DeleteInput"), &ctx)
            .unwrap();
        assert_eq!(
            protocol.option_value("DeleteInput"),
            Some(&Value::Bool(false))
        );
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
        let (mut state, protocol) = drive_to_curves(&["l"]);
        state.feed_curve(&protocol, line).unwrap();
        match state.payload(&protocol) {
            Err(reason) => assert!(reason.contains("already single span"), "{reason}"),
            other => panic!("expected a no-op message, got {other:?}"),
        }
    }

    #[test]
    fn a_curve_out_of_order_is_malformed() {
        let (mut state, protocol) = drive_to_curves(&["c", "d"]);
        assert_eq!(
            state.feed_curve(&protocol, four_span_cubic("d")),
            Err(Error::Malformed)
        );
    }
}
