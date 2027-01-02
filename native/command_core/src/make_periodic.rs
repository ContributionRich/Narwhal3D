// SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MakePeriodic` (#1288): turn each selected closed non-periodic NURBS curve
//! into a periodic curve of the same shape, keeping the input curve unless
//! `DeleteInput` is set.
//!
//! Flow: one `ObjectsMulti` step ("Select curves to make periodic:") with the
//! `DeleteInput` option; the host then feeds every selected curve's exact
//! NURBS form (`nc_session_feed_curve`) and the command plans its effect on
//! the last one. All computation is `narwhal_pure_core::make_periodic` on the
//! exact curve:
//!
//! * a curve that is already periodic is left exactly as it is and reported;
//! * `Smooth=Yes` smooths every kink instead (the periodic uniform curve on the
//!   control points, `make_periodic_smooth`); with `Smooth=No` a curve with no
//!   exact periodic form is refused by name;
//! * an open curve (or a degree-1 curve) is refused by name and nothing is
//!   altered;
//! * the effect carries one periodic curve per converted source (`JOIN_NEW`),
//!   so the host adds them in ONE Undo record and deletes the inputs only
//!   when `DeleteInput=Yes`.
//!
//! The host performs the document edit and acknowledges it; nothing here
//! touches the document.

use crate::curve_input::CurveData;
use crate::curve_output::{OutputCurve, JOIN_NEW, KIND_NURBS};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    Arg, Context, Descriptor, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use narwhal_pure_core::make_periodic::{make_periodic, make_periodic_smooth, MakePeriodicError};
use std::sync::{Arc, OnceLock};

pub const NAME: &str = "MakePeriodic";

/// The curve selection prompt.
pub const SELECT: &str = "Select curves to make periodic:";

/// OURS: most curves one run converts.
pub const MAX_CURVES: usize = 65_536;

/// `NcMakePeriodicState.role`.
pub const ROLE_SELECT: u32 = 0;
/// Feed every selected object's exact NURBS form, in `names` order.
pub const ROLE_CURVES: u32 = 1;

/// One run's planned document change.
#[derive(Clone, Debug, PartialEq)]
pub struct MakePeriodicRequest {
    /// The converted curves (their source names), in selection order.
    pub names: Vec<String>,
    /// Every periodic curve, parallel to `names`.
    pub curves: Vec<OutputCurve>,
    /// `DeleteInput=Yes`: the host removes each source curve after adding its
    /// periodic curve.
    pub delete_input: bool,
    /// Curves already periodic, left exactly as they are.
    pub unchanged: Vec<String>,
    /// Selected objects that are not curves (nothing to convert).
    pub non_curves: usize,
}

impl MakePeriodicRequest {
    /// `[converted, unchanged, non_curves]`, then `[1, 0, 0]` per converted curve.
    pub fn rows(&self) -> Vec<[f64; 3]> {
        let mut rows = vec![[
            self.names.len() as f64,
            self.unchanged.len() as f64,
            self.non_curves as f64,
        ]];
        rows.extend(self.names.iter().map(|_| [1.0, 0.0, 0.0]));
        rows
    }
}

/// Read-only snapshot of live session state.
#[derive(Clone, Debug, PartialEq)]
pub struct MakePeriodicSnapshot {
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
            // Smooth (makeperiodic.htm): Yes smooths every kink by making the curve
            // periodic-uniform on its control points; No (OURS default) keeps the
            // shape exactly and refuses a kinked curve. Offered at the selection
            // step, so only when nothing was preselected, as the help says.
            options: vec![
                OptionSpec {
                    name: "DeleteInput".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(false)),
                },
                OptionSpec {
                    name: "Smooth".into(),
                    kind: OptionKind::Toggle,
                    default: Some(Value::Bool(false)),
                },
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
pub struct MakePeriodicState {
    /// Fed curves, in `names` order.
    curves: Vec<CurveData>,
}

impl MakePeriodicState {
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

    /// Plans the conversion of every fed curve. Every refusal names the curve.
    pub fn payload(&self, protocol: &Protocol) -> Result<Payload, String> {
        let selected = Self::names(protocol);
        if selected.is_empty() {
            return Err(format!("{NAME}: select one or more curves first"));
        }
        let delete_input = matches!(
            protocol.option_value("DeleteInput"),
            Some(Value::Bool(true))
        );
        let smooth = matches!(protocol.option_value("Smooth"), Some(Value::Bool(true)));
        let curves: Vec<&CurveData> = self.curves.iter().filter(|c| c.is_curve()).collect();
        if curves.is_empty() {
            return Err(format!(
                "{NAME}: only curves can be made periodic -- the selection contains no curves"
            ));
        }
        let mut names = Vec::new();
        let mut out = Vec::new();
        let mut unchanged = Vec::new();
        for curve in curves {
            let nurbs = curve
                .nurbs()
                .ok_or_else(|| format!("{NAME}: {} has no NURBS form", curve.name))?;
            let (degree, knots) = nurbs.degree_and_knots();
            let convert = if smooth {
                make_periodic_smooth
            } else {
                make_periodic
            };
            match convert(degree, knots, &curve.cvs) {
                Ok(converted) if converted.unchanged => unchanged.push(curve.name.clone()),
                Ok(converted) => {
                    let periodic = OutputCurve::new(
                        KIND_NURBS,
                        JOIN_NEW,
                        0,
                        converted.degree as u32,
                        converted.rational,
                        &converted.knots,
                        &converted.cvs,
                    )
                    .map_err(|why| format!("{NAME}: {}: {}", curve.name, why.message()))?;
                    out.push(periodic);
                    names.push(curve.name.clone());
                }
                Err(MakePeriodicError::Open) => {
                    return Err(format!(
                        "{NAME}: {} is open -- only closed curves can be made periodic",
                        curve.name
                    ))
                }
                Err(MakePeriodicError::DegreeTooLow) => {
                    return Err(format!(
                        "{NAME}: {} has degree 1 -- a periodic curve needs degree at least 2",
                        curve.name
                    ))
                }
                Err(MakePeriodicError::InvalidInput) => {
                    return Err(format!("{NAME}: {} has invalid NURBS data", curve.name))
                }
                Err(
                    MakePeriodicError::Singular
                    | MakePeriodicError::NotExact
                    | MakePeriodicError::TooManySpans,
                ) => {
                    return Err(format!(
                        "{NAME}: {} cannot be made periodic without changing its shape \
                         (Smooth=Yes smooths its kinks)",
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
            return Err(format!("{NAME}: {names} already periodic -- nothing to do"));
        }
        Ok(Payload::MakePeriodic(MakePeriodicRequest {
            names,
            curves: out,
            delete_input,
            unchanged,
            non_curves: self.curves.iter().filter(|c| !c.is_curve()).count(),
        }))
    }

    pub fn snapshot(&self, protocol: &Protocol) -> MakePeriodicSnapshot {
        MakePeriodicSnapshot {
            step_index: protocol.step_index,
            step_count: protocol.active_steps().len(),
            role: self.role(protocol),
            curve_count: self.curves.len(),
            names: Self::names(protocol),
        }
    }
}

/// The host's APPLIED text is the number of source curves converted.
pub fn applied_message(request: &MakePeriodicRequest, text: &str) -> Option<String> {
    let count: usize = text.parse().ok()?;
    if text != count.to_string() || count != request.names.len() {
        return None;
    }
    let mut msg = format!(
        "Made {count} curve(s) periodic; input {}",
        if request.delete_input {
            "deleted"
        } else {
            "kept"
        }
    );
    if !request.unchanged.is_empty() {
        msg += &format!("; {} curve(s) already periodic", request.unchanged.len());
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

    /// A closed clamped cubic: eight control points of a wavy loop and back
    /// to its start (six spans).
    fn closed_clamped_cubic(name: &str) -> CurveData {
        let knots = [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 6.0, 6.0];
        // C2 seam (see the pure_core fixture): P1-P0 == P8-P7 and
        // 6P0-9P1+3P2 == 3P6-9P7+6P8, so a periodic cubic reproduces it.
        let cvs = [
            0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 3.0, 1.0, 0.0, 1.0, 3.0, 4.0, 0.0, 1.0, 0.0,
            6.0, 0.0, 1.0, -3.0, 4.0, 0.0, 1.0, -9.0, 1.0, 0.0, 1.0, -2.0, 0.0, 0.0, 1.0, 0.0, 0.0,
            0.0, 1.0,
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
    fn drive_to_curves(names: &[&str]) -> (MakePeriodicState, Protocol) {
        let state = MakePeriodicState::default();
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
    fn applied_message_prints_the_conversion() {
        let request = MakePeriodicRequest {
            names: vec!["c".into()],
            curves: Vec::new(),
            delete_input: false,
            unchanged: vec!["d".into()],
            non_curves: 1,
        };
        let msg = applied_message(&request, "1").unwrap();
        assert!(msg.contains("Made 1 curve(s) periodic"), "{msg}");
        assert!(msg.contains("input kept"), "{msg}");
        assert!(msg.contains("already periodic"), "{msg}");
        assert!(msg.contains("skipped 1 non-curve"), "{msg}");
        // A count that does not match the request is refused, not trusted.
        assert_eq!(applied_message(&request, "2"), None);
        assert_eq!(applied_message(&request, "x"), None);
    }

    #[test]
    fn rows_carry_the_counts() {
        let request = MakePeriodicRequest {
            names: vec!["c".into(), "e".into()],
            curves: Vec::new(),
            delete_input: true,
            unchanged: vec!["d".into()],
            non_curves: 0,
        };
        assert_eq!(
            request.rows(),
            vec![[2.0, 1.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0]]
        );
    }

    #[test]
    fn closed_cubic_plans_one_periodic_curve() {
        let (mut state, protocol) = drive_to_curves(&["c"]);
        let step = state
            .feed_curve(&protocol, closed_clamped_cubic("c"))
            .unwrap();
        assert_eq!(step.next, Next::Execute);
        let Payload::MakePeriodic(request) = state.payload(&protocol).unwrap() else {
            panic!("wrong payload");
        };
        assert_eq!(request.names, ["c"]);
        assert_eq!(request.curves.len(), 1);
        assert!(!request.delete_input);
        assert!(request.unchanged.is_empty());
        let c = &request.curves[0];
        assert_eq!(c.degree(), 3, "the same degree");
    }

    #[test]
    fn delete_input_toggles_from_the_step() {
        let mut state = MakePeriodicState::default();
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
    fn an_open_curve_is_refused_by_name() {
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
            Err(reason) => assert!(
                reason.contains("l has degree 1") || reason.contains("l is open"),
                "{reason}"
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_curve_out_of_order_is_malformed() {
        let (mut state, protocol) = drive_to_curves(&["c", "d"]);
        assert_eq!(
            state.feed_curve(&protocol, closed_clamped_cubic("d")),
            Err(Error::Malformed)
        );
    }

    /// A closed cubic with a C0 seam: refused with Smooth=No, made periodic with
    /// Smooth=Yes (typed at the selection step).
    #[test]
    fn smooth_makes_a_kinked_seam_periodic() {
        let knots = [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 3.0, 3.0];
        let pts = [
            [0.0, 0.0],
            [4.0, 0.0],
            [4.0, 4.0],
            [2.0, 6.0],
            [0.0, 4.0],
            [0.0, 0.0],
        ];
        let cvs: Vec<f64> = pts.iter().flat_map(|p| [p[0], p[1], 0.0, 1.0]).collect();
        let kinked = || CurveData::new("k", 0, 3, 0, &knots, &cvs).unwrap();
        let (mut state, protocol) = drive_to_curves(&["k"]);
        state.feed_curve(&protocol, kinked()).unwrap();
        let err = state.payload(&protocol).unwrap_err();
        assert!(err.contains("without changing its shape"), "{err}");

        let mut state = MakePeriodicState::default();
        let mut protocol = Protocol::new(descriptor());
        let ctx = ctx();
        protocol.begin(&ctx);
        state
            .feed(&mut protocol, Input::Text("Smooth=Yes"), &ctx)
            .unwrap();
        state.feed(&mut protocol, Input::Text("k"), &ctx).unwrap();
        state.feed(&mut protocol, Input::Enter, &ctx).unwrap();
        state.feed_curve(&protocol, kinked()).unwrap();
        let Payload::MakePeriodic(request) = state.payload(&protocol).unwrap() else {
            panic!("wrong payload");
        };
        assert_eq!(request.names, ["k"]);
        let c = &request.curves[0];
        assert_eq!(c.degree(), 3);
        // Five cyclic control points wrapped by three.
        assert_eq!(c.cvs().len() / 4, 5 + 3);
    }
}
