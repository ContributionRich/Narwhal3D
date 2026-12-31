//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `MakeNonPeriodic` (#1207): each selected periodic curve or surface becomes a clamped one
//! of the same shape.
//!
//! The command has one step, the selection, with a `DeleteInput` option (default No).
//! The host then feeds every selected curve's exact NURBS form (`nc_session_feed_curve`) and
//! the last one runs the command. `narwhal_pure_core::make_nonperiodic` clamps the ends
//! exactly. A curve that is not periodic is reported and left alone.
//!
//! A single surface is fed without data (`NC_CURVE_SINGLE_SURFACE`): the request names it and
//! the host clamps its own exact surface with
//! `narwhal_pure_core::make_nonperiodic::make_nonperiodic_surface`, in every direction it is
//! periodic in, and reports how many changed. Anything else is refused by name and nothing
//! changes.
//!
//! The host adds the new objects, and deletes the inputs when asked, in ONE Undo record.

use crate::curve_input::{CurveData, CURVE_SINGLE_SURFACE};
use crate::curve_output::{OutputCurve, JOIN_NEW, KIND_NURBS};
use crate::engine::{Error, Input, Payload};
use crate::protocol::{
    Arg, Context, Descriptor, Next, OptionKind, OptionSpec, Protocol, Step, StepKind, Value,
};
use narwhal_pure_core::make_nonperiodic::make_nonperiodic;
use std::sync::{Arc, OnceLock};

pub const NAME: &str = "MakeNonPeriodic";
/// OURS: the selection prompt.
pub const SELECT: &str = "Select periodic curves or surfaces to make non-periodic:";

/// One run's document change.
#[derive(Clone, Debug, PartialEq)]
pub struct MakeNonPeriodicRequest {
    /// The converted curves in selection order, then every selected surface (see
    /// [`Self::surfaces`]): the host finds out which of the surfaces are periodic.
    pub names: Vec<String>,
    /// The clamped curve for each converted curve, the first of `names`.
    pub curves: Vec<OutputCurve>,
    pub delete_input: bool,
    /// How many selected curves were not periodic, and stay as they are.
    pub unchanged: usize,
}

impl MakeNonPeriodicRequest {
    /// The converted curves' names, one for each of `curves`.
    pub fn curve_names(&self) -> &[String] {
        &self.names[..self.curves.len()]
    }

    /// The selected surfaces' names.
    pub fn surfaces(&self) -> &[String] {
        &self.names[self.curves.len()..]
    }

    /// `[converted curves, unchanged curves, 1 when the inputs are deleted]`.
    pub fn row(&self) -> [f64; 3] {
        [
            self.curves.len() as f64,
            self.unchanged as f64,
            f64::from(u8::from(self.delete_input)),
        ]
    }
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
pub struct MakeNonPeriodicState {
    /// The fed curves, in selection order.
    curves: Vec<CurveData>,
}

impl MakeNonPeriodicState {
    /// The selected names, once the selection is made.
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
    pub fn payload(&self, protocol: &Protocol) -> Result<Payload, String> {
        let mut request = MakeNonPeriodicRequest {
            names: Vec::new(),
            curves: Vec::new(),
            delete_input: protocol.option_value("DeleteInput") == Some(&Value::Bool(true)),
            unchanged: 0,
        };
        let mut surfaces = Vec::new();
        for curve in &self.curves {
            let name = &curve.name;
            if curve.flags & CURVE_SINGLE_SURFACE != 0 {
                surfaces.push(name.clone());
                continue;
            }
            if !curve.is_curve() {
                return Err(format!(
                    "{NAME}: {name} is not a curve or a single surface; nothing changed"
                ));
            }
            if curve.knots.is_empty() {
                return Err(format!("{NAME}: {name} has no NURBS form; nothing changed"));
            }
            let clamped = make_nonperiodic(curve.degree, &curve.knots, &curve.cvs, curve.rational)
                .map_err(|_| format!("{NAME}: {name} has invalid curve data; nothing changed"))?;
            let Some(clamped) = clamped else {
                request.unchanged += 1;
                continue;
            };
            let output = OutputCurve::new(
                KIND_NURBS,
                JOIN_NEW,
                0,
                curve.degree as u32,
                curve.rational,
                &clamped.knots,
                &clamped.cvs,
            )
            .map_err(|why| format!("{NAME}: {name}: {}; nothing changed", why.message()))?;
            request.names.push(name.clone());
            request.curves.push(output);
        }
        request.names.append(&mut surfaces);
        if request.names.is_empty() {
            return Err(format!(
                "{NAME}: {} curve(s) already non-periodic; nothing changed",
                request.unchanged
            ));
        }
        Ok(Payload::MakeNonPeriodic(request))
    }
}

/// The message for an applied run; `text` is how many objects the host added: every curve of
/// the request and at least one object in all. Surfaces it did not add were not periodic.
pub fn applied_message(request: &MakeNonPeriodicRequest, text: &str) -> Option<String> {
    let added: usize = text.parse().ok()?;
    let curves = request.curves.len();
    if added == 0 || added < curves || added > request.names.len() {
        return None;
    }
    let surfaces = added - curves;
    let unchanged = request.unchanged + request.names.len() - added;
    let what = match (curves, surfaces) {
        (_, 0) => format!("{curves} curve(s)"),
        (0, _) => format!("{surfaces} surface(s)"),
        _ => format!("{curves} curve(s) and {surfaces} surface(s)"),
    };
    let input = if request.delete_input {
        "deleted"
    } else {
        "kept"
    };
    let mut message = format!("Made {what} non-periodic; input {input}");
    if unchanged > 0 {
        message += &format!("; {unchanged} already non-periodic");
    }
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve_input::{CURVE_HOST_SPLITS_EXACT, CURVE_NOT_A_CURVE};
    use crate::engine::{CommandId, Effect, Outcome, Reply, Session, Transition};
    use crate::protocol::CPlane;

    /// A uniform periodic quadratic round the square (0,0) (6,0) (6,6) (0,6).
    fn ring(name: &str) -> CurveData {
        let points = [[0.0, 0.0], [6.0, 0.0], [6.0, 6.0], [0.0, 6.0]];
        let cvs: Vec<f64> = (0..6)
            .flat_map(|i| [points[i % 4][0], points[i % 4][1], 0.0, 1.0])
            .collect();
        let knots = [-1.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
        CurveData::new(name, 1, 2, 0, &knots, &cvs).unwrap()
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
                Session::new(CommandId::MakeNonPeriodic, 0, &Self::context(&selection));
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

        fn planned(&self) -> MakeNonPeriodicRequest {
            match self.reply.effect.as_ref() {
                Some(Effect {
                    payload: Payload::MakeNonPeriodic(request),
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
    fn a_selected_periodic_curve_is_clamped_and_kept() {
        let mut run = Run::new(&["Ring"]);
        assert_eq!(
            run.session.make_nonperiodic_wants().as_deref(),
            Some("Ring")
        );
        assert!(
            run.input(Input::Text("Other")).is_err(),
            "only the curve is awaited"
        );
        run.curve(ring("Ring")).unwrap();
        let request = run.planned();
        assert_eq!(request.names, ["Ring"]);
        assert!(!request.delete_input);
        // By hand: a quadratic starts and ends halfway along its first leg, at (3, 0).
        let curve = &request.curves[0];
        assert_eq!(curve.degree(), 2);
        assert_eq!(curve.knots(), [0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0]);
        assert_eq!(curve.cvs()[..4], [3.0, 0.0, 0.0, 1.0]);
        assert_eq!(curve.cvs()[20..], [3.0, 0.0, 0.0, 1.0]);
        let id = run.reply.effect.as_ref().unwrap().id;
        let rows = run.session.effect_points(run.request, id).unwrap();
        assert_eq!(rows, [[1.0, 0.0, 0.0]]);
        run.applied("1").unwrap();
        assert_eq!(run.reply.transition, Transition::Done);
        assert_eq!(
            run.reply.message,
            "Made 1 curve(s) non-periodic; input kept"
        );
    }

    #[test]
    fn delete_input_and_unchanged_curves_are_reported() {
        let mut run = Run::new(&[]);
        assert_eq!(
            run.reply.prompt,
            "Select periodic curves or surfaces to make non-periodic ( DeleteInput=No ):"
        );
        run.input(Input::Text("DeleteInput")).unwrap();
        for name in ["A", "Line", "B"] {
            run.input(Input::Text(name)).unwrap();
            assert_eq!(run.session.make_nonperiodic_wants(), None);
        }
        run.input(Input::Enter).unwrap();
        run.curve(ring("A")).unwrap();
        assert_eq!(
            run.curve(ring("B")),
            Err(Error::Malformed),
            "Line comes next"
        );
        run.curve(line("Line")).unwrap();
        run.curve(ring("B")).unwrap();
        let request = run.planned();
        assert_eq!(request.names, ["A", "B"]);
        assert_eq!(request.row(), [2.0, 1.0, 1.0]);
        assert_eq!(
            run.applied("3"),
            Err(Error::Malformed),
            "two curves, not three"
        );
        run.applied("2").unwrap();
        assert_eq!(
            run.reply.message,
            "Made 2 curve(s) non-periodic; input deleted; 1 already non-periodic"
        );
    }

    #[test]
    fn a_curve_that_is_already_non_periodic_changes_nothing() {
        let mut run = Run::new(&["Line"]);
        run.curve(line("Line")).unwrap();
        assert_eq!(run.reply.transition, Transition::Cancelled);
        assert!(run.reply.effect.is_none());
        assert_eq!(
            run.reply.message,
            "MakeNonPeriodic: 1 curve(s) already non-periodic; nothing changed"
        );
    }

    fn surface(name: &str) -> CurveData {
        let flags = CURVE_NOT_A_CURVE | CURVE_SINGLE_SURFACE;
        CurveData::new(name, flags, 0, 0, &[], &[]).unwrap()
    }

    #[test]
    fn surfaces_are_named_for_the_host_after_the_curves() {
        let mut run = Run::new(&["Srf A", "Ring", "Line", "Srf B"]);
        for object in [
            surface("Srf A"),
            ring("Ring"),
            line("Line"),
            surface("Srf B"),
        ] {
            run.curve(object).unwrap();
        }
        let request = run.planned();
        assert_eq!(request.names, ["Ring", "Srf A", "Srf B"]);
        assert_eq!(request.curve_names(), ["Ring"]);
        assert_eq!(request.surfaces(), ["Srf A", "Srf B"]);
        assert_eq!(request.curves.len(), 1);
        assert_eq!(request.row(), [1.0, 1.0, 0.0]);
        for text in ["0", "4", "x"] {
            assert_eq!(run.applied(text), Err(Error::Malformed), "{text}");
        }
        // The curve and one surface were added; Line and the other surface were not periodic.
        run.applied("2").unwrap();
        assert_eq!(
            run.reply.message,
            "Made 1 curve(s) and 1 surface(s) non-periodic; input kept; 2 already non-periodic"
        );
    }

    #[test]
    fn a_surface_alone_is_left_to_the_host() {
        let mut run = Run::new(&["Srf"]);
        run.curve(surface("Srf")).unwrap();
        assert_eq!(run.planned().surfaces(), ["Srf"]);
        run.applied("1").unwrap();
        assert_eq!(
            run.reply.message,
            "Made 1 surface(s) non-periodic; input kept"
        );
    }

    #[test]
    fn a_polysurface_stops_the_whole_run() {
        let mut run = Run::new(&["Ring", "Polysurface 1"]);
        run.curve(ring("Ring")).unwrap();
        let flags = CURVE_NOT_A_CURVE | CURVE_HOST_SPLITS_EXACT;
        run.curve(CurveData::new("Polysurface 1", flags, 0, 0, &[], &[]).unwrap())
            .unwrap();
        assert_eq!(run.reply.transition, Transition::Cancelled);
        assert!(run.reply.effect.is_none());
        assert_eq!(
            run.reply.message,
            "MakeNonPeriodic: Polysurface 1 is not a curve or a single surface; nothing changed"
        );
    }
}
