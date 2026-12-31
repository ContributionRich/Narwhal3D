// SPDX-License-Identifier: GPL-3.0-or-later
//! FitCrv, run by the host itself (NEW in the native host; `shape_cmds` routes its object
//! pick and option line here): each picked curve is refitted to the chosen degree within
//! the tolerance ([`narwhal_pure_core::fit_crv`]). The result is an approximation, and the
//! report says so with the largest measured deviation and the control point count.
//!
//! All or nothing: a picked object that is not a curve, or one curve with no fit within the
//! tolerance, refuses the whole run by name. All curves of a run are ONE Undo record.
//!
//! AngleTolerance (MEASURED, commands/fitcrv.htm): a kink turning by more than it is kept
//! as an exact kink ([`fit_crv_keeping_kinks`]); smaller kinks are refit smoothly.
//!
//! OURS (intended, reported): Degree starts at 3 and DeleteInput at Yes, both kept for the
//! next run; Tolerance starts each run at the document tolerance; AngleTolerance follows the
//! document angle tolerance until one is typed, then that value is kept for the next run. With DeleteInput=Yes a
//! curve keeps its identity, layer and attributes; with No the new curve goes on the
//! source curve's layer.
use super::curves1::approx_deviation;
use super::App;
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::fit_crv::{fit_crv_keeping_kinks, FitError, MAX_POINTS};
use narwhal_pure_core::rebuild_curve::MAX_DEGREE;

/// Options kept between runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub degree: usize,
    pub delete_input: bool,
    /// AngleTolerance in degrees (none: the document's angle tolerance).
    pub angle: Option<f64>,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            degree: 3,
            delete_input: true,
            angle: None,
        }
    }
}

fn py_g(v: f64) -> String {
    narwhal_pure_core::coords_message::py_format_g(v)
}

/// The option list shown in both prompts.
pub(super) fn options(s: &Sticky, tolerance: f64, angle: f64) -> String {
    format!(
        "( Degree={}  Tolerance={}  DeleteInput={}  AngleTolerance={} )",
        s.degree,
        py_g(tolerance),
        if s.delete_input { "Yes" } else { "No" },
        py_g(angle)
    )
}

/// Applies one option word, or says why not.
pub(super) fn set_option(
    word: &str,
    s: &mut Sticky,
    tolerance: &mut Option<f64>,
) -> Result<(), String> {
    let (name, value) = match word.split_once('=') {
        Some((n, v)) => (n.trim(), v.trim()),
        None => (word, ""),
    };
    match name.to_ascii_lowercase().as_str() {
        "degree" => match value.parse::<usize>() {
            Ok(v) if (1..=MAX_DEGREE).contains(&v) => s.degree = v,
            _ => return Err(format!("Degree must be from 1 to {MAX_DEGREE}")),
        },
        "tolerance" => match value.parse::<f64>() {
            Ok(v) if v.is_finite() && v > 0.0 => *tolerance = Some(v),
            _ => return Err("Tolerance must be a positive number".into()),
        },
        "angletolerance" => match value.parse::<f64>() {
            Ok(v) if (0.0..=180.0).contains(&v) => s.angle = Some(v),
            _ => return Err("AngleTolerance must be from 0 to 180 degrees".into()),
        },
        "deleteinput" => match value.to_ascii_lowercase().as_str() {
            "" => s.delete_input = !s.delete_input,
            "yes" | "y" => s.delete_input = true,
            "no" | "n" => s.delete_input = false,
            _ => return Err("DeleteInput is Yes or No".into()),
        },
        _ => return Err(format!("\"{word}\" is not an option")),
    }
    Ok(())
}

impl App {
    /// The tolerance a run uses when none is typed: the document's.
    pub(super) fn fit_tolerance(&self) -> f64 {
        super::effects_sweeps::refit_tolerance(self.history.authority.as_ref())
    }

    /// The AngleTolerance a run uses (degrees): the typed one, else the document's.
    pub(super) fn fit_angle(&self, s: &Sticky) -> f64 {
        s.angle.unwrap_or_else(|| {
            self.history
                .authority
                .as_ref()
                .map_or(1.0, |a| a.doc.angle_tolerance_degrees())
        })
    }

    /// Refits the curves `names` (display names). `Ok`: the report lines.
    pub(super) fn fit_curves(
        &mut self,
        names: &[String],
        s: Sticky,
        tolerance: f64,
    ) -> Result<Vec<String>, String> {
        let angle = self.fit_angle(&s).to_radians();
        let mut made: Vec<([u8; 16], Geometry)> = Vec::new();
        let mut lines = Vec::new();
        for n in names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| &o.id_string() == n) else {
                return Err(format!("no object named '{n}'"));
            };
            let id = o.id;
            let label = self.label_of(hd::Id(id));
            let Geometry::Curve(c) = &o.geometry else {
                return Err(format!("'{label}' is not a curve"));
            };
            let f = fit_crv_keeping_kinks(
                c.order, &c.knots, &c.cvs, c.rational, s.degree, tolerance, angle,
            )
            .map_err(|e| match e {
                FitError::Unreachable { best } => format!(
                    "'{label}' cannot be fitted within {} at degree {} with up to \
                         {MAX_POINTS} control points (closest: {})",
                    py_g(tolerance),
                    s.degree,
                    py_g(best)
                ),
                FitError::LoneKink => format!(
                    "'{label}' is closed with one kink sharper than AngleTolerance={} and \
                         a smooth seam; keeping that kink is not implemented yet",
                    py_g(angle.to_degrees())
                ),
                _ => format!("'{label}' could not be measured"),
            })?;
            lines.push(format!(
                "FitCrv: {label}: {} control points; {}",
                f.point_count,
                approx_deviation(f.deviation)
            ));
            let fitted = NurbsCurve {
                order: f.order,
                knots: f.knots,
                cvs: f.cvs,
                rational: false,
            };
            made.push((id, Geometry::Curve(fitted)));
        }
        self.put_curves(names, made, s.delete_input)?;
        Ok(lines)
    }

    /// The new curves `made` (with the id of the curve each is from) in one Undo record: in
    /// place of the curves `names`, or beside them on their layers.
    pub(super) fn put_curves(
        &mut self,
        names: &[String],
        made: Vec<([u8; 16], Geometry)>,
        delete_input: bool,
    ) -> Result<(), String> {
        if delete_input {
            let keep = self.selection_names();
            let done = self
                .history
                .modify_each(&mut self.scene.doc, names, |id, g| {
                    let planned = made.iter().find(|(i, _)| i == id).expect("planned");
                    *g = planned.1.clone();
                    Ok(())
                });
            self.scene.rebuild();
            self.select_names(&keep);
            done?;
        } else {
            let layers = made
                .iter()
                .map(|(id, _)| self.layer_id_of(hd::Id(*id)))
                .collect();
            let geometry = made.into_iter().map(|(_, g)| g).collect();
            self.add_named("Curve", geometry, layers)?;
            self.scene.selected.clear();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, typed};
    use super::*;
    use narwhal_pure_core::nearest::Nurbs;

    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn said(a: &App, text: &str) -> bool {
        a.hud.cmd.transcript().iter().any(|l| l.contains(text))
    }
    fn log(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }
    fn radius_error(c: &NurbsCurve, r: f64) -> f64 {
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (t0, t1) = n.domain();
        (0..1000)
            .map(|i| {
                let p = n.point(t0 + (t1 - t0) * f64::from(i) / 1000.0);
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - r)
                    .abs()
                    .max(p[2].abs())
            })
            .fold(0.0, f64::max)
    }

    #[test]
    fn a_refit_circle_stays_within_tolerance_and_one_undo_restores_it() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let whole = curve(&a, 0);
        let id = a.scene.doc.objects[0].id;
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "FitCrv\n");
        assert!(
            said(
                &a,
                "( Degree=3  Tolerance=0.01  DeleteInput=Yes  AngleTolerance=1 )"
            ),
            "{}",
            log(&a)
        );
        typed(&mut a, "\n");
        assert!(a.shapec.is_none(), "{}", log(&a));
        assert!(said(&a, " control points; "), "{}", log(&a));
        assert!(said(&a, "approximate: largest deviation "), "{}", log(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(a.scene.doc.objects[0].id, id, "identity kept");
        let fit = curve(&a, 0);
        assert_eq!((fit.order, fit.rational), (4, false));
        assert!(radius_error(&fit, 5.0) <= a.fit_tolerance());
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(curve(&a, 0), whole);
    }

    #[test]
    fn a_tolerance_that_cannot_be_met_creates_and_changes_nothing() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        let whole = curve(&a, 0);
        let n = undos(&a);
        a.scene.selected = vec![0];
        typed(&mut a, "FitCrv\nTolerance=1e-13\nDeleteInput=No\n\n");
        assert!(a.shapec.is_none());
        assert!(said(&a, "cannot be fitted within 1e-13"), "{}", log(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(curve(&a, 0), whole);
        assert_eq!(undos(&a), n);
    }

    /// Two curves, picked after the command started; DeleteInput=No keeps both and adds
    /// both fits as one record, with the end points of an open curve exact.
    #[test]
    fn delete_input_no_adds_the_fits_in_one_undo() {
        let mut a = app();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n9,1,2\n\n");
        typed(&mut a, "Line\n0,0,0\n4,1,0\n");
        let before = [curve(&a, 0), curve(&a, 1)];
        let n = undos(&a);
        a.scene.selected.clear();
        typed(&mut a, "FitCrv\n");
        assert!(said(&a, "Select curves to fit"), "{}", log(&a));
        typed(&mut a, "Degree=5\nDeleteInput\n");
        assert!(said(&a, "Degree=5  Tolerance=0.01  DeleteInput=No"));
        let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        a.shapec_pick_curves_for_test(names);
        typed(&mut a, "\n\n");
        assert_eq!(a.scene.doc.objects.len(), 4, "{}", log(&a));
        assert_eq!(undos(&a), n + 1);
        for (k, src) in before.iter().enumerate() {
            assert_eq!(&curve(&a, k), src, "the input stays");
            let fit = curve(&a, k + 2);
            assert_eq!(fit.order, 6);
            let ends = |c: &NurbsCurve| {
                let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
                let (t0, t1) = n.domain();
                [n.point(t0), n.point(t1)]
            };
            assert_eq!(ends(&fit), ends(src));
        }
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        typed(&mut a, "Redo\n");
        assert_eq!(a.scene.doc.objects.len(), 4);
    }

    /// A selection with a non-curve, and a corner no smooth fit can hold, refuse the whole
    /// run by name; bad option values are reported and the command keeps running.
    #[test]
    fn refusals_are_by_name_and_change_nothing() {
        let mut a = app();
        typed(&mut a, "Circle\n0,0,0\n5\n");
        typed(&mut a, "Point\n1,1,0\n");
        let n = undos(&a);
        a.scene.selected = vec![0, 1];
        typed(&mut a, "FitCrv\n\n");
        assert!(said(&a, "is not a curve; nothing changed"), "{}", log(&a));
        assert_eq!(undos(&a), n);

        typed(&mut a, "Polyline\n0,0,0\n5,0,0\n5,5,0\n\n");
        let n = undos(&a);
        let shapes = [curve(&a, 0), curve(&a, 2)];
        a.scene.selected = vec![0, 2];
        typed(&mut a, "FitCrv\nDegree=12\nTolerance=0\nAngle=1\n");
        assert!(said(&a, "Degree must be from 1 to 11"));
        assert!(said(&a, "Tolerance must be a positive number"));
        assert!(said(&a, "\"Angle=1\" is not an option"));
        assert!(a.shapec.is_some());
        // A corner within AngleTolerance is refit smoothly: no fit at this tolerance.
        typed(&mut a, "Tolerance=0.0001\nAngleTolerance=180\n\n");
        assert!(said(&a, "cannot be fitted within 0.0001"), "{}", log(&a));
        assert_eq!(undos(&a), n);
        assert_eq!([curve(&a, 0), curve(&a, 2)], shapes, "not even the circle");
    }

    /// AngleTolerance: a corner sharper than it stays an exact kink (the L fits within a
    /// tight tolerance, through its corner); the typed value is kept for the next run.
    #[test]
    fn angle_tolerance_keeps_a_sharp_corner_as_a_kink() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,0\n5,0,0\n5,5,0\n\n");
        a.scene.selected = vec![0];
        let n = undos(&a);
        typed(&mut a, "FitCrv\nTolerance=0.0001\nAngleTolerance=10\n\n");
        assert!(said(&a, "FitCrv: "), "{}", log(&a));
        assert_eq!(undos(&a), n + 1, "one Undo step");
        let c = curve(&a, 0);
        assert_eq!(c.order, 4);
        let corner = (0..c.cvs.len() / 4)
            .find(|&i| c.cvs[i * 4..i * 4 + 3] == [5.0, 0.0, 0.0])
            .expect("the corner is a control point");
        let t = c.knots[corner];
        assert_eq!(
            c.knots.iter().filter(|&&u| u == t).count(),
            3,
            "a full-multiplicity knot: an exact kink"
        );
        a.scene.selected = vec![0];
        typed(&mut a, "FitCrv\n");
        assert!(said(&a, "AngleTolerance=10 )"), "{}", log(&a));
        typed(&mut a, "AngleTolerance=200\n");
        assert!(said(&a, "AngleTolerance must be from 0 to 180 degrees"));
    }
}
