// SPDX-License-Identifier: GPL-3.0-or-later
//! FixedLengthCrvEdit (#1861), a stepped command (`step_cmds`): a curve's points are
//! dragged to new places while the curve keeps its length. MEASURED (reference help):
//! "allows dragging points on a curve to change its shape without changing the curve's
//! length"; steps "Select a curve. Pick a point on the curve. Pick a point to move to.
//! Press Enter to end the command."; option Copy.
//!
//! Each drag is `pure_core::fixed_length_edit::drag`: same degree and knots, through the
//! new point, the length measured equal within the model tolerance, else refused with the
//! reason and the curve left as it was. The drags are kept until Enter, which stores the
//! result as ONE Undo step; Esc leaves the document unchanged.
//!
//! OURS (flagged): the picked point is the curve's closest point to the pick; Copy starts
//! at No; with Copy=Yes the original stays and the edited curve is added beside it.

use super::step_cmds::{Ask, State};
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use narwhal_host_document as hd;
use narwhal_pure_core::fixed_length_edit::drag;
use narwhal_pure_core::nearest::{search, Nurbs};

pub(super) const CMD: &str = "FixedLengthCrvEdit";

/// Sticky options.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sticky {
    pub(super) copy: bool,
}

fn yes(b: bool) -> &'static str {
    if b {
        "Yes"
    } else {
        "No"
    }
}

pub(super) fn prompt(st: &State, s: &Sticky) -> String {
    let copy = format!("( Copy={} )", yes(s.copy));
    match st.ask {
        Ask::Curve => format!("Select the curve to edit {copy}"),
        Ask::To => format!("Point to move to {copy}"),
        _ if st.flc_drags > 0 => {
            format!("Point on the curve to drag {copy}. Press Enter when done")
        }
        _ => format!("Point on the curve to drag {copy}"),
    }
}

/// A typed option (`Ok(true)`: taken); Err is the message.
pub(super) fn option(word: &str, s: &mut Sticky) -> Result<bool, String> {
    let (key, value) = match word.split_once('=') {
        Some((a, b)) => (a.trim(), Some(b.trim().to_ascii_lowercase())),
        None => (word.trim(), None),
    };
    if key.eq_ignore_ascii_case("Copy") {
        s.copy = match value.as_deref() {
            None => !s.copy,
            Some("yes") => true,
            Some("no") => false,
            Some(_) => return Err(format!("{CMD}: Copy is Yes or No")),
        };
        return Ok(true);
    }
    Ok(false)
}

fn nurbs(c: &NurbsCurve) -> Option<Nurbs<'_>> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}

impl App {
    /// The curve picked: its points are dragged next.
    pub(super) fn fixed_length_curve(&mut self, id: String) -> Changed {
        let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == id) else {
            return self.step_say(format!("{CMD}: the object is no longer in the document"));
        };
        let label = self.label_of(hd::Id(o.id));
        let Geometry::Curve(c) = &o.geometry else {
            return self.step_say(format!("{CMD}: '{label}' is not a curve"));
        };
        let c = c.clone();
        // Refused now, not after a pick, when no drag could be made.
        if let Err(e) = self.fixed_length_check(&c) {
            return self.step_say(format!("{CMD}: '{label}': {e}"));
        }
        let st = self.step_state().expect("running").1;
        st.flc = Some((id, c));
        st.flc_drags = 0;
        st.ask = Ask::From;
        self.step_say(String::new())
    }

    fn fixed_length_check(&self, c: &NurbsCurve) -> Result<(), String> {
        let n = nurbs(c).ok_or("the curve data is not valid")?;
        let (t0, _) = n.domain();
        let here = n.point(t0);
        drag(
            c.order,
            &c.knots,
            &c.cvs,
            c.rational,
            t0,
            here,
            self.model_tolerance(),
        )
        .map(|_| ())
        .map_err(|e| e.message())
    }

    /// A point at a FixedLengthCrvEdit step.
    pub(super) fn fixed_length_point(&mut self, p: P3) -> Changed {
        let tol = self.model_tolerance();
        let st = self.step_state().expect("running").1;
        let (_, c) = st.flc.clone().expect("the curve");
        let Some(n) = nurbs(&c) else {
            return self.step_say(format!("{CMD}: the curve data is not valid"));
        };
        if st.ask == Ask::From {
            st.flc_t = search(&n, p, false).t;
            st.ask = Ask::To;
            return self.step_say(String::new());
        }
        st.ask = Ask::From;
        let t = st.flc_t;
        match drag(c.order, &c.knots, &c.cvs, c.rational, t, p, tol) {
            Ok((cvs, length)) => {
                let st = self.step_state().expect("running").1;
                let edited = NurbsCurve { cvs, ..c };
                st.flc.as_mut().expect("the curve").1 = edited;
                st.flc_drags += 1;
                let l = super::split_refit::number(length);
                self.step_say(format!("{CMD}: length kept at {l}"))
            }
            Err(e) => self.step_say(format!("{CMD}: {}; the curve is as it was", e.message())),
        }
    }

    /// Enter: the edited curve stored as ONE Undo step (nothing when nothing was dragged).
    pub(super) fn fixed_length_finish(&mut self) -> Changed {
        let st = self.step_state().expect("running").1;
        if st.ask == Ask::Curve || st.flc_drags == 0 {
            return self.shapec_end(format!("{CMD}: nothing dragged; nothing changed"), false);
        }
        let (id, c) = st.flc.take().expect("the curve");
        let copy = self.shapec_sticky.step.fixed_length.copy;
        let layer = (self.scene.doc.objects.iter())
            .find(|o| o.id_string() == id)
            .and_then(|o| self.layer_id_of(hd::Id(o.id)));
        let remove = if copy { Vec::new() } else { vec![id] };
        let made = self
            .add_curve_exact(CMD, &remove, c, layer)
            .map(|name| format!("{CMD}: edited curve {name}, length unchanged"))
            .map_err(|e| format!("{CMD}: {e}"));
        self.step_finish(made)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;

    /// The whole transcript (messages come before the next prompt).
    fn last(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }

    fn curves(a: &App) -> Vec<NurbsCurve> {
        (a.scene.doc.objects.iter())
            .filter_map(|o| match &o.geometry {
                Geometry::Curve(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    fn length(c: &NurbsCurve) -> f64 {
        narwhal_pure_core::arclength::nurbs_curve_length(c.order, &c.knots, &c.cvs, c.rational)
            .unwrap()
    }

    /// A 10-unit open degree-3 curve (a straight line, rebuilt).
    fn ten(a: &mut App) -> String {
        typed(a, "Curve\n0,0,0\n3,0,0\n7,0,0\n10,0,0\n\n");
        let c = &curves(a)[0];
        assert_eq!(c.order, 4);
        assert!((length(c) - 10.0).abs() < 1e-9);
        a.scene.doc.objects[0].id_string()
    }

    /// A drag keeps the length within tolerance, passes through the new point, is ONE
    /// Undo step for two drags, and replaces the curve.
    #[test]
    fn a_dragged_curve_stays_ten_units_long() {
        let mut a = app();
        let c = ten(&mut a);
        let before = undos(&a);
        typed(&mut a, &format!("{CMD}\n{c}\n5,0,0\n5,3,0\n"));
        assert!(last(&a).contains("length kept at 10"), "{}", last(&a));
        typed(&mut a, "2,0,0\n2,-1,0\n\n");
        assert!(last(&a).contains("length unchanged"), "{}", last(&a));
        assert_eq!(undos(&a), before + 1, "ONE Undo step");
        let all = curves(&a);
        assert_eq!(all.len(), 1, "the curve is replaced");
        let e = &all[0];
        assert!(
            (length(e) - 10.0).abs() <= a.model_tolerance(),
            "{}",
            length(e)
        );
        assert_eq!(e.order, 4, "same degree");
        let n = nurbs(e).unwrap();
        let hit = search(&n, [2.0, -1.0, 0.0], false);
        assert!(
            hit.distance < 1e-9,
            "through the last target: {}",
            hit.distance
        );
        typed(&mut a, "Undo\n");
        assert!(
            (curves(&a)[0].cvs[4] - 3.0).abs() < 1e-12,
            "Undo brings it back"
        );
    }

    #[test]
    fn copy_yes_keeps_the_original() {
        let mut a = app();
        let c = ten(&mut a);
        let original = curves(&a)[0].clone();
        typed(&mut a, &format!("{CMD}\nCopy=Yes\n{c}\n5,0,0\n5,3,0\n\n"));
        let all = curves(&a);
        assert_eq!(all.len(), 2, "{}", last(&a));
        assert_eq!(all[0], original);
        assert!((length(&all[1]) - 10.0).abs() <= a.model_tolerance());
    }

    /// Enter before any drag, and an arc (rational), change nothing.
    #[test]
    fn nothing_dragged_and_arcs_change_nothing() {
        let mut a = app();
        let c = ten(&mut a);
        let before = undos(&a);
        typed(&mut a, &format!("{CMD}\n{c}\n\n"));
        assert!(last(&a).contains("nothing changed"), "{}", last(&a));
        assert_eq!(undos(&a), before);
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n3\n");
        let c = a.scene.doc.objects[0].id_string();
        typed(&mut a, &format!("{CMD}\n{c}\n"));
        assert!(last(&a).contains("not implemented yet"), "{}", last(&a));
    }
}
