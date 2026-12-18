// SPDX-License-Identifier: GPL-3.0-or-later
//! Document effects of command_core's curve commands: Fillet and Chamfer between two curves.
//! command_core owns the steps, options, refusals and the exact solvers; the host
//! applies the exact output (new NURBS curves, or exact sub-curves of the fed curve) as ONE
//! Undo record. A result the native host cannot hold yet (a joined curve of several
//! segments) is refused by name and changes nothing.
use super::App;
use crate::commands::Effect;
use crate::document::{Geometry, NurbsCurve};
use narwhal_command_core::curve_output::OutputCurve;
use narwhal_command_core::fillet;

/// Whether [`App::curve_effect`] applies `effect`.
pub(super) fn handles(effect: &Effect) -> bool {
    matches!(effect, Effect::Corner { .. })
}

/// An output curve's exact NURBS form as a document curve.
fn curve_of(c: &OutputCurve) -> Result<Geometry, String> {
    let d = c.data.as_ref().ok_or("an output curve without data")?;
    Ok(Geometry::Curve(NurbsCurve {
        order: d.degree + 1,
        knots: d.knots.clone(),
        cvs: d.cvs.clone(),
        rational: d.rational,
    }))
}

/// One group's curve; several pieces would be one joined curve, which the native host's
/// document cannot hold yet.
fn one(curves: &[OutputCurve], group: u32, what: &str) -> Result<Geometry, String> {
    let parts: Vec<&OutputCurve> = curves.iter().filter(|c| c.group == group).collect();
    match parts.as_slice() {
        [c] => curve_of(c),
        [] => Err(format!(
            "{what}: command_core gave no curve for a changed input"
        )),
        _ => Err(format!(
            "{what}: joined curves are not implemented in the native host yet (use Join=No)"
        )),
    }
}

impl App {
    /// Applies a curve command's effect as one Undo record; refusals change nothing.
    pub(super) fn curve_effect(&mut self, effect: Effect) -> Result<(String, bool), String> {
        match effect {
            Effect::Corner { chamfer, request } => self.corner(chamfer, request),
            _ => Err("not a curve effect".into()),
        }
    }

    fn color_of(&self, name: &str) -> [u8; 4] {
        self.scene
            .doc
            .objects
            .iter()
            .find(|o| o.id_string() == name)
            .map_or(crate::edit::DEFAULT_COLOR, |o| o.color)
    }

    /// Fillet / Chamfer: replace or delete each input as command_core says and add the
    /// corner curve, all in one record. APPLIED text: the corner's name when one was added,
    /// else the first replacement's (the app's `_TwoCurveCmd._native_apply`).
    fn corner(
        &mut self,
        chamfer: bool,
        r: fillet::CornerRequest,
    ) -> Result<(String, bool), String> {
        let what = if chamfer { "Chamfer" } else { "Fillet" };
        let mut remove = Vec::new();
        let mut made = Vec::new();
        for (k, action) in r.actions.iter().enumerate() {
            let Some(name) = r.names.get(k) else { continue };
            match *action {
                fillet::REPLACE => {
                    made.push(one(&r.curves, k as u32, what)?);
                    remove.push(name.clone());
                }
                fillet::DELETE => remove.push(name.clone()),
                _ => {}
            }
        }
        if r.flags & fillet::ADD_CORNER != 0 {
            made.push(one(&r.curves, 2, what)?);
        }
        if made.is_empty() && remove.is_empty() {
            return Ok((String::new(), false));
        }
        let color = r
            .names
            .first()
            .map_or(crate::edit::DEFAULT_COLOR, |n| self.color_of(n));
        let names = self
            .history
            .replace(&mut self.scene.doc, &remove, made, color)?;
        let shown = if r.flags & fillet::ADD_CORNER != 0 {
            names.last().cloned()
        } else {
            names.first().cloned()
        };
        Ok((shown.unwrap_or_default(), true))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{app, last, typed};
    use crate::document::Geometry;
    use crate::tess::P3;

    /// The curve's control points (dehomogenized) and weights.
    fn curve(a: &super::App, k: usize) -> (Vec<P3>, Vec<f64>) {
        let Geometry::Curve(c) = &a.scene.doc.objects[k].geometry else {
            panic!("not a curve: {:?}", a.scene.doc.objects[k].geometry)
        };
        (
            c.cvs
                .chunks_exact(4)
                .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
                .collect(),
            c.cvs.chunks_exact(4).map(|h| h[3]).collect(),
        )
    }

    fn near(a: P3, b: P3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }

    fn ends(a: &super::App, k: usize) -> (P3, P3) {
        let (p, _) = curve(a, k);
        (p[0], *p.last().unwrap())
    }

    fn names(a: &super::App) -> Vec<String> {
        a.scene.doc.objects.iter().map(|o| o.id_string()).collect()
    }

    /// Two lines meeting at the origin: along -x from (10,0,0), then up to (0,10,0).
    fn corner() -> (super::App, String, String) {
        let mut a = app();
        typed(&mut a, "Line\n10,0,0\n0,0,0\n");
        typed(&mut a, "Line\n0,0,0\n0,10,0\n");
        let n = names(&a);
        (a, n[0].clone(), n[1].clone())
    }

    #[test]
    fn fillet_trims_both_lines_and_adds_an_exact_arc_in_one_undo() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nRadius=2\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let arc = (0..3)
            .find(|k| curve(&a, *k).1.iter().any(|w| (w - 1.0).abs() > 1e-12))
            .expect("a rational arc");
        let (s, e) = ends(&a, arc);
        assert!(
            (near(s, [2.0, 0.0, 0.0]) && near(e, [0.0, 2.0, 0.0]))
                || (near(e, [2.0, 0.0, 0.0]) && near(s, [0.0, 2.0, 0.0])),
            "{s:?} {e:?}"
        );
        let (cvs, w) = curve(&a, arc);
        assert_eq!(cvs.len(), 3, "one exact quarter arc: 3 control points");
        assert!((w[1] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        // the lines now stop at the arc
        let lines: Vec<(P3, P3)> = (0..3).filter(|k| *k != arc).map(|k| ends(&a, k)).collect();
        assert!(lines
            .iter()
            .any(|(p, q)| near(*p, [10.0, 0.0, 0.0]) && near(*q, [2.0, 0.0, 0.0])));
        assert!(lines
            .iter()
            .any(|(p, q)| near(*p, [0.0, 2.0, 0.0]) && near(*q, [0.0, 10.0, 0.0])));
        assert_eq!(a.prompt(), "Command:");
        typed(&mut a, "Undo\n");
        assert_eq!(names(&a), vec![l1, l2], "one Undo restores both lines");
    }

    #[test]
    fn chamfer_cuts_both_lines_and_adds_the_exact_chamfer_line() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Chamfer\nDistances\n1\n3\n{l1}\n{l2}\n"));
        assert_eq!(a.scene.doc.objects.len(), 3, "{:?}", a.hud.cmd.transcript());
        let segment = (0..3).map(|k| ends(&a, k)).find(|(p, q)| {
            (near(*p, [1.0, 0.0, 0.0]) && near(*q, [0.0, 3.0, 0.0]))
                || (near(*q, [1.0, 0.0, 0.0]) && near(*p, [0.0, 3.0, 0.0]))
        });
        assert!(
            segment.is_some(),
            "{:?}",
            (0..3).map(|k| ends(&a, k)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn fillet_join_is_refused_by_name_and_changes_nothing() {
        let (mut a, l1, l2) = corner();
        typed(&mut a, &format!("Fillet\nJoin=Yes\n{l1}\n{l2}\n"));
        assert!(
            a.hud
                .cmd
                .transcript()
                .iter()
                .any(|m| m.contains("joined curves are not implemented in the native host yet")),
            "{:?}",
            a.hud.cmd.transcript()
        );
        assert_eq!(names(&a), vec![l1, l2]);
    }

    #[test]
    fn scale2d_scale1d_and_rotate3d_transform_exactly() {
        let mut a = app();
        typed(&mut a, "Line\n1,0,1\n2,0,1\n");
        let l = names(&a)[0].clone();
        typed(&mut a, &format!("Scale2D\n{l}\n\n0,0,0\n2\n"));
        assert_eq!(
            ends(&a, 0),
            ([2.0, 0.0, 1.0], [4.0, 0.0, 1.0]),
            "{}",
            last(&a)
        );
        typed(&mut a, &format!("Scale1D\n{l}\n\n0,0,0\n0.5\n1,0,0\n"));
        assert_eq!(
            ends(&a, 0),
            ([1.0, 0.0, 1.0], [2.0, 0.0, 1.0]),
            "{}",
            last(&a)
        );
        typed(&mut a, &format!("Rotate3D\n{l}\n\n0,0,0\n0,0,1\n90\n"));
        let (p, q) = ends(&a, 0);
        assert!(
            near(p, [0.0, 1.0, 1.0]) && near(q, [0.0, 2.0, 1.0]),
            "{p:?} {q:?} {}",
            last(&a)
        );
        typed(&mut a, "Undo\n");
        assert_eq!(ends(&a, 0), ([1.0, 0.0, 1.0], [2.0, 0.0, 1.0]));
    }
}
