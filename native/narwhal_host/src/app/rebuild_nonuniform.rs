// SPDX-License-Identifier: GPL-3.0-or-later
//! RebuildCrvNonUniform, run by the host itself (NEW in the native host; `shape_cmds` routes
//! its object pick and option line here): each picked curve is refitted with its knots where
//! the deviation is largest ([`narwhal_pure_core::rebuild_nonuniform`]). The result is an
//! approximation, and the report says so with the largest measured deviation and the control
//! point count.
//!
//! A curve that is not within RequestedTolerance at MaxPointCount is still rebuilt, as near as
//! it gets, and the report says that the tolerance was not reached. A picked object that is
//! not a curve refuses the whole run by name. All curves of a run are ONE Undo record.
//!
//! OURS (intended, reported): MaxPointCount starts at 100, Degree at 3 and DeleteInput at Yes,
//! all kept for the next run; RequestedTolerance starts each run at the document tolerance.
//! A corner sharper than the document angle tolerance is kept exactly when MaxPointCount has
//! room for it. With DeleteInput=Yes a curve keeps its identity, layer and attributes; with
//! No the new curve goes on the source curve's layer.
use super::curves1::approx_deviation;
use super::App;
use crate::document::{Geometry, NurbsCurve};
use narwhal_host_document as hd;
use narwhal_pure_core::coords_message::py_format_g;
use narwhal_pure_core::fit_crv::FitError;
use narwhal_pure_core::rebuild_curve::MAX_DEGREE;
use narwhal_pure_core::rebuild_nonuniform::{least_points, rebuild_nonuniform, MAX_POINT_COUNT};

/// Options kept between runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sticky {
    pub max_points: usize,
    pub degree: usize,
    pub delete_input: bool,
}

impl Default for Sticky {
    fn default() -> Self {
        Self {
            max_points: 100,
            degree: 3,
            delete_input: true,
        }
    }
}

/// The option list shown in both prompts.
pub(super) fn options(s: &Sticky, tolerance: f64) -> String {
    format!(
        "( MaxPointCount={}  RequestedTolerance={}  Degree={}  DeleteInput={} )",
        s.max_points,
        py_format_g(tolerance),
        s.degree,
        if s.delete_input { "Yes" } else { "No" },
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
        "maxpointcount" => match value.parse::<usize>() {
            Ok(v) if (2..=MAX_POINT_COUNT).contains(&v) => s.max_points = v,
            _ => return Err(format!("MaxPointCount must be from 2 to {MAX_POINT_COUNT}")),
        },
        "requestedtolerance" | "requiredtolerance" => match value.parse::<f64>() {
            Ok(v) if v.is_finite() && v > 0.0 => *tolerance = Some(v),
            _ => return Err("RequestedTolerance must be a positive number".into()),
        },
        "degree" => match value.parse::<usize>() {
            Ok(v) if (1..=MAX_DEGREE).contains(&v) => s.degree = v,
            _ => return Err(format!("Degree must be from 1 to {MAX_DEGREE}")),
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
    /// Rebuilds the curves `names` (display names). `Ok`: the report lines.
    pub(super) fn rebuild_nonuniform(
        &mut self,
        names: &[String],
        s: Sticky,
        tolerance: f64,
    ) -> Result<Vec<String>, String> {
        let angle = self.fit_angle(&Default::default()).to_radians();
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
            let f = rebuild_nonuniform(
                c.order,
                &c.knots,
                &c.cvs,
                c.rational,
                s.degree,
                tolerance,
                s.max_points,
                angle,
            )
            .map_err(|e| match e {
                FitError::BadOption => format!(
                    "MaxPointCount={} is too few for '{label}' at Degree={}: an open curve \
                     needs {}, a closed one {}",
                    s.max_points,
                    s.degree,
                    least_points(s.degree, false),
                    least_points(s.degree, true)
                ),
                _ => format!("'{label}' could not be measured"),
            })?;
            let missed = if f.reached {
                String::new()
            } else {
                format!(
                    "; RequestedTolerance={} was not reached with MaxPointCount={}",
                    py_format_g(tolerance),
                    s.max_points
                )
            };
            lines.push(format!(
                "RebuildCrvNonUniform: {label}: {} control points; {}{missed}",
                f.curve.point_count,
                approx_deviation(f.curve.deviation)
            ));
            let fitted = NurbsCurve {
                order: f.curve.order,
                knots: f.curve.knots,
                cvs: f.curve.cvs,
                rational: false,
            };
            made.push((id, Geometry::Curve(fitted)));
        }
        self.put_curves(names, made, s.delete_input)?;
        Ok(lines)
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
    fn log(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }
    fn said(a: &App, text: &str) -> bool {
        log(a).contains(text)
    }
    fn at(c: &NurbsCurve, f: f64) -> [f64; 3] {
        let n = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational).unwrap();
        let (t0, t1) = n.domain();
        n.point(if f == 1.0 { t1 } else { t0 + (t1 - t0) * f })
    }
    /// The largest distance from the circle of radius 5 about the origin.
    fn off(c: &NurbsCurve) -> f64 {
        (0..=2000)
            .map(|i| {
                let p = at(c, f64::from(i) / 2000.0);
                ((p[0] * p[0] + p[1] * p[1]).sqrt() - 5.0)
                    .abs()
                    .max(p[2].abs())
            })
            .fold(0.0, f64::max)
    }
    /// An app with the exact half circle of radius 5 from (5, 0) to (-5, 0), selected.
    fn arc() -> App {
        let mut a = app();
        typed(&mut a, "Arc\n0,0,0\n5,0,0\n-5,0,0\n");
        assert_eq!(a.scene.doc.objects.len(), 1, "{}", log(&a));
        assert!(curve(&a, 0).rational && off(&curve(&a, 0)) < 1e-12);
        a.scene.selected = vec![0];
        a
    }

    #[test]
    fn an_arc_rebuilt_is_within_the_tolerance_with_its_end_points() {
        let mut a = arc();
        let (whole, id, n) = (curve(&a, 0), a.scene.doc.objects[0].id, undos(&a));
        typed(&mut a, "RebuildCrvNonUniform\n");
        assert!(
            said(
                &a,
                "( MaxPointCount=100  RequestedTolerance=0.01  Degree=3  DeleteInput=Yes )"
            ),
            "{}",
            log(&a)
        );
        typed(&mut a, "RequestedTolerance=1e-4\n\n");
        assert!(a.shapec.is_none(), "{}", log(&a));
        assert!(said(&a, " control points; approximate: largest deviation "));
        assert!(!said(&a, "not reached"), "{}", log(&a));
        assert_eq!(a.scene.doc.objects.len(), 1);
        assert_eq!(a.scene.doc.objects[0].id, id, "identity kept");
        let c = curve(&a, 0);
        assert_eq!((c.order, c.rational), (4, false));
        assert!(off(&c) <= 1e-4, "{}", off(&c));
        assert_eq!(
            [at(&c, 0.0), at(&c, 1.0)],
            [at(&whole, 0.0), at(&whole, 1.0)]
        );
        assert_eq!(undos(&a), n + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), whole);
        // The tolerance starts at the document's again.
        a.scene.selected = vec![0];
        typed(&mut a, "RebuildCrvNonUniform\n");
        assert!(a.prompt().contains("RequestedTolerance=0.01"));
    }

    #[test]
    fn a_small_point_count_says_the_tolerance_was_not_reached() {
        let mut a = arc();
        let n = undos(&a);
        typed(
            &mut a,
            "RebuildCrvNonUniform\nMaxPointCount=5\nRequiredTolerance=1e-6\n\n",
        );
        assert!(said(
            &a,
            ": 5 control points; approximate: largest deviation "
        ));
        assert!(
            said(
                &a,
                "; RequestedTolerance=1e-06 was not reached with MaxPointCount=5"
            ),
            "{}",
            log(&a)
        );
        let c = curve(&a, 0);
        assert_eq!(c.cvs.len(), 20, "the best curve is there");
        assert!(off(&c) > 1e-6 && off(&c) < 1.0, "{}", off(&c));
        assert_eq!(undos(&a), n + 1);
    }

    #[test]
    fn delete_input_no_keeps_the_original() {
        let mut a = arc();
        typed(&mut a, "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n9,1,2\n\n");
        let before = [curve(&a, 0), curve(&a, 1)];
        let n = undos(&a);
        a.scene.selected.clear();
        typed(&mut a, "RebuildCrvNonUniform\n");
        assert!(said(&a, "Select curves to rebuild ( "), "{}", log(&a));
        typed(&mut a, "Degree=5\nDeleteInput\n");
        let names: Vec<String> = a.scene.doc.objects.iter().map(|o| o.id_string()).collect();
        a.shapec_pick_curves_for_test(names);
        typed(&mut a, "\n\n");
        assert_eq!(a.scene.doc.objects.len(), 4, "{}", log(&a));
        assert_eq!([curve(&a, 0), curve(&a, 1)], before);
        assert_eq!((curve(&a, 2).order, curve(&a, 3).order), (6, 6));
        assert_eq!(undos(&a), n + 1, "one Undo step for both");
        typed(&mut a, "Undo\n");
        assert_eq!(a.scene.doc.objects.len(), 2);
        // Kept for the next run.
        a.scene.selected = vec![0];
        typed(&mut a, "RebuildCrvNonUniform\n");
        assert!(a.prompt().contains("Degree=5  DeleteInput=No"));
    }

    #[test]
    fn refusals_are_by_name_and_change_nothing() {
        let mut a = arc();
        typed(&mut a, "Point\n1,1,0\n");
        let (whole, n) = (curve(&a, 0), undos(&a));
        a.scene.selected = vec![0, 1];
        typed(&mut a, "RebuildCrvNonUniform\n\n");
        assert!(said(&a, "is not a curve; nothing changed"), "{}", log(&a));
        a.scene.selected = vec![0];
        typed(
            &mut a,
            "RebuildCrvNonUniform\nMaxPointCount=1\nRequestedTolerance=0\nDegree=12\nDeleteInput=x\nKnots=1\n",
        );
        for text in [
            "MaxPointCount must be from 2 to 500",
            "RequestedTolerance must be a positive number",
            "Degree must be from 1 to 11",
            "DeleteInput is Yes or No",
            "\"Knots=1\" is not an option",
        ] {
            assert!(said(&a, text), "{text}: {}", log(&a));
        }
        assert!(a.shapec.is_some());
        typed(&mut a, "MaxPointCount=3\n\n");
        assert!(said(&a, "MaxPointCount=3 is too few for "), "{}", log(&a));
        assert!(said(&a, "an open curve needs 4, a closed one 6"));
        assert_eq!((undos(&a), curve(&a, 0)), (n, whole));
    }
}
