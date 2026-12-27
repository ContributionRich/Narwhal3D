//! SPDX-License-Identifier: GPL-3.0-or-later
//! RemoveMultiKnot (#91): the repeated interior knots of each selected curve come out, as
//! far as the curve stays within the document tolerance
//! (`narwhal_pure_core::remove_knot::remove_repeats`), all of one run as ONE Undo step.
//!
//! OURS: a surface is counted as skipped, not simplified yet; the repeats that hold the
//! shape are reported; the wording.
use super::*;
use narwhal_pure_core::remove_knot::remove_repeats;
use std::collections::HashMap;

const NAME: &str = "RemoveMultiKnot";

fn knots(n: usize) -> String {
    format!("{n} repeated knot{}", if n == 1 { "" } else { "s" })
}

impl App {
    pub(super) fn remove_multi_knots(&mut self, ids: &[hd::Id]) -> Changed {
        let (lines, changed) = self.remove_multi_knots_of(ids);
        let named = |l: String| format!("{NAME}: {l}");
        let text: Vec<_> = lines.into_iter().map(named).collect();
        self.curve_tool_end(text.join("\n"), changed)
    }

    fn remove_multi_knots_of(&mut self, ids: &[hd::Id]) -> (Vec<String>, bool) {
        let tolerance = self.model_tolerance();
        let (mut lines, mut skipped, mut removed) = (Vec::new(), 0, 0);
        let (mut names, mut new) = (Vec::new(), HashMap::new());
        for &id in ids {
            let curve = match self.geometry_of(id) {
                Some(Geometry::Curve(c)) => c,
                _ => {
                    skipped += 1;
                    continue;
                }
            };
            let label = self.label_of(id);
            let Some(r) = remove_repeats(
                curve.order,
                &curve.knots,
                &curve.cvs,
                curve.rational,
                tolerance,
            ) else {
                lines.push(format!("'{label}' cannot be read; left as it is"));
                continue;
            };
            if r.kept > 0 {
                lines.push(format!(
                    "{} of '{label}' stay{}: without them it would leave the tolerance {}",
                    knots(r.kept),
                    if r.kept == 1 { "s" } else { "" },
                    narwhal_pure_core::coords_message::py_format_g(tolerance)
                ));
            }
            if r.removed == 0 {
                continue;
            }
            removed += r.removed;
            names.push(self.display_name(id).expect("listed"));
            new.insert(
                id.0,
                NurbsCurve {
                    knots: r.knots,
                    cvs: r.cvs,
                    ..curve
                },
            );
        }
        if skipped > 0 {
            let are = if skipped == 1 {
                "object that is not a curve"
            } else {
                "objects that are not curves"
            };
            lines.push(format!("skipped {skipped} {are}"));
        }
        if new.is_empty() {
            lines.push("no repeated knot removed; nothing changed".into());
            return (lines, false);
        }
        let edit = |id: &[u8; 16], g: &mut Geometry| {
            *g = Geometry::Curve(new.get(id).ok_or("the curve is gone")?.clone());
            Ok(())
        };
        let done = self.history.modify_each(&mut self.scene.doc, &names, edit);
        self.scene.rebuild();
        if let Err(e) = done {
            return (vec![format!("{e}; nothing changed")], false);
        }
        let n = new.len();
        let s = if n == 1 { "" } else { "s" };
        lines.push(format!("{} removed from {n} curve{s}", knots(removed)));
        (lines, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    const ARCH: &str = "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n\n";
    const FAR_ARCH: &str = "Curve\n20,0,0\n20,6,0\n26,6,0\n26,0,0\n\n";

    fn curve(a: &App, i: usize) -> NurbsCurve {
        match &a.scene.doc.objects[i].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("{g:?}"),
        }
    }

    /// What the command says with everything selected.
    fn run(a: &mut App) -> String {
        a.scene.selected = (0..a.scene.doc.objects.len() as u32).collect();
        a.hud.cmd.message("before");
        typed(a, "RemoveMultiKnot\n");
        assert!(a.crv_tool.is_none());
        let t = a.hud.cmd.transcript().join("\n");
        let said = t.rsplit("before\n").next().unwrap();
        let ours = |l: &&str| l.starts_with("RemoveMultiKnot: ") && !l.contains("Take repeated");
        said.lines().filter(ours).collect::<Vec<_>>().join("\n")
    }

    /// `at` typed `times` times as the place of a new knot in object `i`.
    fn insert(a: &mut App, i: usize, at: &str, times: usize) {
        let id = a.scene.doc.objects[i].id_string();
        typed(
            a,
            &format!("InsertKnot\n{id}\n{}\n", format!("{at}\n").repeat(times)),
        );
    }

    fn apart(a: &NurbsCurve, b: &NurbsCurve) -> f64 {
        let (a, b) = (nurbs(a).unwrap(), nurbs(b).unwrap());
        assert_eq!(a.domain(), b.domain());
        let (t0, t1) = a.domain();
        let at = |i: i32| t0 + (t1 - t0) * f64::from(i) / 200.0;
        (0..=200)
            .map(|i| dist(a.point(at(i)), b.point(at(i))))
            .fold(0.0, f64::max)
    }

    /// Two curves with repeated knots keep each knot once and their shape, stored in the
    /// document, and one Undo gives both back.
    #[test]
    fn remove_multi_knot_of_two_curves_in_one_undo() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, ARCH);
        typed(&mut a, FAR_ARCH);
        insert(&mut a, 0, "3,4.5,0", 3);
        insert(&mut a, 0, "23,4.5,0", 2); // a changed curve goes to the end of the list
        let mut before: Vec<_> = [0, 1].map(|i| curve(&a, i)).into();
        before.sort_by(|x, y| x.cvs[0].total_cmp(&y.cvs[0]));
        assert_eq!([0, 1].map(|i| before[i].cvs.len() / 4), [7, 6]);
        let steps = a.history.authority.as_ref().unwrap().doc.undo_count();
        assert_eq!(
            run(&mut a),
            "RemoveMultiKnot: 3 repeated knots removed from 2 curves"
        );
        let sorted = |a: &App| {
            let mut v: Vec<_> = [0, 1].map(|i| curve(a, i)).into();
            v.sort_by(|x, y| x.cvs[0].total_cmp(&y.cvs[0]));
            v
        };
        let after = sorted(&a);
        for (b, c) in before.iter().zip(&after) {
            assert_eq!(c.cvs.len() / 4, 5, "one knot is left");
            assert_eq!(c.knots.len(), 7);
            assert!(apart(b, c) < 1e-9);
        }
        let doc = &a.history.authority.as_ref().unwrap().doc;
        assert_eq!(doc.undo_count(), steps + 1);
        typed(&mut a, "Undo\n");
        assert_eq!(sorted(&a), before);
        typed(&mut a, "Redo\n");
        assert_eq!(sorted(&a), after);
    }

    /// Repeats that make a real corner stay, with the reason; nothing is recorded.
    #[test]
    fn remove_multi_knot_leaves_a_corner() {
        let mut a = app();
        typed(&mut a, ARCH);
        insert(&mut a, 0, "3,4.5,0", 3);
        // Pull the point on the curve up: a corner.
        let name = [a.scene.doc.objects[0].id_string()];
        let lift = |g: &mut Geometry| {
            let Geometry::Curve(c) = g else { panic!() };
            c.cvs[3 * 4 + 1] += 2.0;
            Ok(())
        };
        a.history.modify(&mut a.scene.doc, &name, lift).unwrap();
        a.scene.rebuild();
        let before = curve(&a, 0);
        let label = a.label_of(hd::Id(a.scene.doc.objects[0].id));
        assert_eq!(
            run(&mut a),
            format!(
                "RemoveMultiKnot: 2 repeated knots of '{label}' stay: without them it would \
                 leave the tolerance 0.01\n\
                 RemoveMultiKnot: no repeated knot removed; nothing changed"
            )
        );
        assert_eq!(curve(&a, 0), before);
    }

    /// Other objects are counted, and a curve whose knots are all single is left alone.
    #[test]
    fn remove_multi_knot_skips_what_has_none() {
        let mut a = app();
        typed(&mut a, "Point\n1,2,0\n");
        typed(&mut a, ARCH);
        insert(&mut a, 1, "3,4.5,0", 1);
        assert_eq!(
            run(&mut a),
            "RemoveMultiKnot: skipped 1 object that is not a curve\n\
             RemoveMultiKnot: no repeated knot removed; nothing changed"
        );
    }

    /// Without a selection the command asks.
    #[test]
    fn remove_multi_knot_asks_for_curves() {
        let mut a = app();
        typed(&mut a, ARCH);
        insert(&mut a, 0, "3,4.5,0", 2);
        a.scene.selected.clear();
        typed(&mut a, "RemoveMultiKnot\n");
        assert_eq!(
            a.prompt(),
            "Select curves to simplify by their repeated knots:"
        );
        a.scene.selected = vec![0];
        typed(&mut a, "\n");
        assert_eq!(curve(&a, 0).cvs.len() / 4, 5);
    }
}
