//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MakeUniform` (#91): each selected curve gets a uniform knot vector and keeps its control
//! points, so every control point influences the curve in the same way and the shape changes
//! slightly.
//!
//! The command has one step, the curve selection, and no options. The host then feeds every
//! selected curve's exact NURBS form (`nc_session_feed_curve`) and the last one runs the
//! command. `narwhal_pure_core::make_uniform` computes the knots. A curve whose knots are
//! uniform already is reported and left alone. An object that is not a curve stops the run
//! and nothing changes: surfaces are not implemented yet.
//!
//! The host replaces each changed curve in place (same layer and attributes) in ONE Undo
//! record.

use crate::curve_input::CurveData;
use crate::curve_output::{OutputCurve, JOIN_NEW, KIND_NURBS};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{Arg, Context, Descriptor, Next, Protocol, Step, StepKind};
use narwhal_pure_core::make_uniform::{make_uniform, Uniform};
use std::sync::{Arc, OnceLock};

pub const NAME: &str = "MakeUniform";
/// OURS: the curve selection prompt (surfaces are not implemented yet).
pub const SELECT: &str = "Select curves to make uniform:";

/// One run's document change.
#[derive(Clone, Debug, PartialEq)]
pub struct MakeUniformRequest {
    /// The changed curves, in selection order; each is replaced.
    pub names: Vec<String>,
    /// The uniform curve for each of `names`.
    pub curves: Vec<OutputCurve>,
    /// How many selected curves were uniform already, and stay as they are.
    pub unchanged: usize,
}

impl MakeUniformRequest {
    /// `[changed, unchanged, 0]`.
    pub fn row(&self) -> [f64; 3] {
        [self.names.len() as f64, self.unchanged as f64, 0.0]
    }
}

pub fn descriptor() -> Arc<Descriptor> {
    static D: OnceLock<Arc<Descriptor>> = OnceLock::new();
    D.get_or_init(|| {
        Arc::new(Descriptor {
            name: NAME.into(),
            steps: vec![(SELECT.into(), StepKind::ObjectsMulti)],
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

/// The selection is the only step, but the command cannot run on it yet: the session stays
/// open for the selected curves' data.
pub fn wait_for_curves(step: Step) -> Step {
    if step.next != Next::Execute {
        return step;
    }
    Step {
        clear_selection: step.clear_selection,
        ..Step::stay(None)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MakeUniformState {
    /// The fed curves, in selection order.
    curves: Vec<CurveData>,
}

impl MakeUniformState {
    fn names(protocol: &Protocol) -> &[String] {
        match protocol.args.first() {
            Some(Arg::Names(names)) => names,
            _ => &[],
        }
    }

    /// The curve the host must feed next, if any.
    pub fn wanted(&self, protocol: &Protocol) -> Option<String> {
        Self::names(protocol).get(self.curves.len()).cloned()
    }

    pub fn feed(
        &mut self,
        protocol: &mut Protocol,
        input: Input<'_>,
        ctx: &Context<'_>,
    ) -> Result<Step, Error> {
        let line = match input {
            Input::Cancel => return Ok(Step::finish(Some(format!("{NAME} cancelled")))),
            Input::Enter => "",
            Input::Text(t) | Input::TextWithCursor(t, _) => t,
            _ => return Err(Error::Unsupported),
        };
        if self.wanted(protocol).is_some() {
            return Err(Error::Unsupported);
        }
        Ok(wait_for_curves(protocol.feed_text(line, ctx)))
    }

    pub fn feed_curve(&mut self, protocol: &Protocol, curve: CurveData) -> Result<Step, Error> {
        if self.wanted(protocol).as_ref() != Some(&curve.name) {
            return Err(Error::Malformed);
        }
        self.curves.push(curve);
        Ok(match self.wanted(protocol) {
            Some(_) => Step::stay(None),
            None => Step::execute(),
        })
    }

    /// The document change, or why nothing is changed.
    pub fn payload(&self, _protocol: &Protocol) -> Result<Payload, String> {
        let mut request = MakeUniformRequest {
            names: Vec::new(),
            curves: Vec::new(),
            unchanged: 0,
        };
        for curve in &self.curves {
            let name = &curve.name;
            if !curve.is_curve() {
                return Err(format!(
                    "{NAME}: {name} is not a curve -- surfaces are not implemented yet; \
                     nothing changed"
                ));
            }
            if curve.knots.is_empty() {
                return Err(format!("{NAME}: {name} has no NURBS form; nothing changed"));
            }
            let knots = match make_uniform(curve.degree, &curve.knots, &curve.cvs, curve.rational)
                .map_err(|_| {
                format!("{NAME}: {name} has invalid curve data; nothing changed")
            })? {
                Uniform::Knots(knots) => knots,
                Uniform::Unchanged => {
                    request.unchanged += 1;
                    continue;
                }
                Uniform::Unsupported => {
                    return Err(format!(
                        "{NAME}: {name} is neither clamped nor periodic -- not implemented \
                         yet; nothing changed"
                    ))
                }
            };
            let output = OutputCurve::new(
                KIND_NURBS,
                JOIN_NEW,
                0,
                curve.degree as u32,
                curve.rational,
                &knots,
                &curve.cvs,
            )
            .map_err(|why| format!("{NAME}: {name}: {}; nothing changed", why.message()))?;
            request.names.push(name.clone());
            request.curves.push(output);
        }
        if request.names.is_empty() {
            return Err(format!(
                "{NAME}: {} curve(s) already uniform; nothing changed",
                request.unchanged
            ));
        }
        Ok(Payload::MakeUniform(request))
    }
}

/// The message for an applied run; `text` is how many curves the host replaced.
pub fn applied_message(request: &MakeUniformRequest, text: &str) -> Option<String> {
    let count = request.names.len();
    if text != count.to_string() {
        return None;
    }
    let mut message = format!("Made {count} curve(s) uniform");
    if request.unchanged > 0 {
        message += &format!("; {} already uniform", request.unchanged);
    }
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve_input::{CURVE_NOT_A_CURVE, CURVE_SINGLE_SURFACE};
    use crate::engine::{CommandId, Effect, Outcome, Reply, Session, Transition};
    use crate::protocol::CPlane;

    /// A clamped cubic with uneven interior knots 3, 7 on [2, 8].
    fn uneven(name: &str) -> CurveData {
        let cvs: Vec<f64> = (0..6)
            .flat_map(|i| [f64::from(i), f64::from(i * i % 5), 0.0, 1.0])
            .collect();
        let knots = [2.0, 2.0, 2.0, 3.0, 7.0, 8.0, 8.0, 8.0];
        CurveData::new(name, 0, 3, 0, &knots, &cvs).unwrap()
    }

    fn line(name: &str) -> CurveData {
        let cvs = [0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 0.0, 1.0];
        CurveData::new(name, 0, 1, 0, &[0.0, 5.0], &cvs).unwrap()
    }

    struct Run {
        session: Session,
        reply: Reply,
        request: u64,
        selection: Vec<String>,
    }

    impl Run {
        fn new(selection: &[&str]) -> Self {
            let selection: Vec<String> = selection.iter().map(|s| s.to_string()).collect();
            let (session, reply) =
                Session::new(CommandId::MakeUniform, 0, &Self::context(&selection));
            Self {
                session,
                reply,
                request: 0,
                selection,
            }
        }

        fn context(selection: &[String]) -> Context<'_> {
            Context {
                cplane: CPlane::WORLD_TOP,
                model_unit: "Millimeters",
                selection,
            }
        }

        fn input(&mut self, input: Input<'_>) -> Result<(), Error> {
            self.request += 1;
            let ctx = Self::context(&self.selection);
            (self.session, self.reply) = self.session.feed(self.request, 0, input, &ctx)?;
            Ok(())
        }

        fn curve(&mut self, curve: CurveData) -> Result<(), Error> {
            self.request += 1;
            (self.session, self.reply) = self.session.feed_curve(self.request, 0, curve)?;
            Ok(())
        }

        fn planned(&self) -> MakeUniformRequest {
            match self.reply.effect.as_ref() {
                Some(Effect {
                    payload: Payload::MakeUniform(request),
                    ..
                }) => request.clone(),
                other => panic!("no document change: {other:?} {}", self.reply.message),
            }
        }

        fn applied(&mut self, text: &str) -> Result<(), Error> {
            let id = self.reply.effect.as_ref().unwrap().id;
            let outcome = Outcome::Applied { revision: 1, text };
            (self.session, self.reply) = self.session.resolve(self.request, id, outcome)?;
            Ok(())
        }
    }

    #[test]
    fn a_selected_curve_gets_uniform_knots_and_keeps_its_control_points() {
        let mut run = Run::new(&["C"]);
        assert_eq!(run.session.make_uniform_wants().as_deref(), Some("C"));
        assert!(
            run.input(Input::Text("Other")).is_err(),
            "only the curve is awaited"
        );
        let source = uneven("C");
        run.curve(source.clone()).unwrap();
        let request = run.planned();
        assert_eq!(request.names, ["C"]);
        let curve = &request.curves[0];
        assert_eq!(curve.degree(), 3);
        assert_eq!(curve.knots(), [2.0, 2.0, 2.0, 4.0, 6.0, 8.0, 8.0, 8.0]);
        assert_eq!(curve.cvs(), source.cvs);
        let id = run.reply.effect.as_ref().unwrap().id;
        let rows = run.session.effect_points(run.request, id).unwrap();
        assert_eq!(rows, [[1.0, 0.0, 0.0]]);
        assert_eq!(
            run.applied("2"),
            Err(Error::Malformed),
            "one curve, not two"
        );
        run.applied("1").unwrap();
        assert_eq!(run.reply.transition, Transition::Done);
        assert_eq!(run.reply.message, "Made 1 curve(s) uniform");
    }

    #[test]
    fn uniform_curves_are_reported_and_the_rest_change() {
        let mut run = Run::new(&[]);
        assert_eq!(run.reply.prompt, "Select curves to make uniform:");
        for name in ["A", "Line"] {
            run.input(Input::Text(name)).unwrap();
            assert_eq!(run.session.make_uniform_wants(), None);
        }
        run.input(Input::Enter).unwrap();
        assert_eq!(
            run.curve(line("Line")),
            Err(Error::Malformed),
            "A comes first"
        );
        run.curve(uneven("A")).unwrap();
        run.curve(line("Line")).unwrap();
        let request = run.planned();
        assert_eq!(request.names, ["A"]);
        assert_eq!(request.row(), [1.0, 1.0, 0.0]);
        run.applied("1").unwrap();
        assert_eq!(
            run.reply.message,
            "Made 1 curve(s) uniform; 1 already uniform"
        );
    }

    #[test]
    fn a_uniform_curve_changes_nothing() {
        let mut run = Run::new(&["Line"]);
        run.curve(line("Line")).unwrap();
        assert_eq!(run.reply.transition, Transition::Cancelled);
        assert!(run.reply.effect.is_none());
        assert_eq!(
            run.reply.message,
            "MakeUniform: 1 curve(s) already uniform; nothing changed"
        );
    }

    #[test]
    fn a_surface_or_an_unclamped_curve_stops_the_whole_run() {
        let mut run = Run::new(&["C", "Surface 1"]);
        run.curve(uneven("C")).unwrap();
        let flags = CURVE_NOT_A_CURVE | CURVE_SINGLE_SURFACE;
        run.curve(CurveData::new("Surface 1", flags, 0, 0, &[], &[]).unwrap())
            .unwrap();
        assert_eq!(run.reply.transition, Transition::Cancelled);
        assert!(run.reply.effect.is_none());
        assert!(run
            .reply
            .message
            .starts_with("MakeUniform: Surface 1 is not a curve -- surfaces are not implemented"));

        let mut run = Run::new(&["Open"]);
        let cvs: Vec<f64> = (0..6).flat_map(|i| [f64::from(i), 0.0, 0.0, 1.0]).collect();
        let knots = [-1.0, 0.0, 1.0, 2.0, 3.0, 4.5, 6.0];
        run.curve(CurveData::new("Open", 0, 2, 0, &knots, &cvs).unwrap())
            .unwrap();
        assert!(run.reply.effect.is_none());
        assert!(
            run.reply.message.contains("neither clamped nor periodic"),
            "{}",
            run.reply.message
        );
    }
}
