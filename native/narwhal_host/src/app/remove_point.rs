//! SPDX-License-Identifier: GPL-3.0-or-later
//! RemoveControlPoint (#1291): selected control points of curves go in one Undo step, or
//! the picked ones of a curve one at a time. The curve moves as little as it can
//! (`narwhal_pure_core::remove_control_point`), and the message says how far at most.
use super::*;
use narwhal_pure_core::remove_control_point::{remove_control_points, Refused};

const NAME: &str = "RemoveControlPoint";

fn points(n: usize) -> String {
    format!("{n} control point{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// The curve `id` without the control points `gone`, and the message for it. An error
    /// says whether another point could still go.
    fn without_points(
        &self,
        id: hd::Id,
        gone: &[usize],
        cmd: &str,
    ) -> Result<(NurbsCurve, String), (String, bool)> {
        let name = self.label_of(id);
        let c = match self.geometry_of(id) {
            Some(Geometry::Curve(c)) if nurbs(&c).is_some() => c,
            None => return Err((format!("No object named '{name}'"), false)),
            _ => {
                return Err((
                    format!("{cmd}: '{name}' is not a curve; nothing changed"),
                    false,
                ))
            }
        };
        let r =
            remove_control_points(c.order, &c.knots, &c.cvs, c.rational, gone).map_err(|e| {
                let why = match e {
                    Refused::TooFew(left) => format!(
                        "'{name}' would keep {}, but a curve of degree {} needs {}",
                        points(left),
                        c.order - 1,
                        c.order
                    ),
                    Refused::NotClamped => {
                        format!(
                            "'{name}' is periodic; make it non-periodic first (MakeNonPeriodic)"
                        )
                    }
                    Refused::End => {
                        format!("the first and last control point of '{name}' hold its ends")
                    }
                    Refused::Needed(i) => {
                        format!("'{name}' needs its control point {}", i + 1)
                    }
                    Refused::Invalid => format!("'{name}' has invalid curve data"),
                };
                let more = matches!(e, Refused::End | Refused::Needed(_));
                (format!("{cmd}: {why}; nothing changed"), more)
            })?;
        let said = format!(
            "{name}: {} removed; {} left; the curve moved by {} at most",
            points(gone.len()),
            r.cvs.len() / 4,
            narwhal_pure_core::coords_message::py_format_g(r.deviation)
        );
        let c = NurbsCurve {
            knots: r.knots,
            cvs: r.cvs,
            ..c
        };
        Ok((c, said))
    }

    /// Puts the new curves in place as ONE Undo record; the object selection stays.
    fn replace_curves(&mut self, new: &[(hd::Id, NurbsCurve)]) -> Result<(), String> {
        let names: Vec<String> = new
            .iter()
            .filter_map(|(id, _)| self.display_name(*id))
            .collect();
        // The caller rebuilds the scene for a changed document, which clears the selection.
        self.scene.keep_after_rebuild = self.scene.selected_ids();
        let r = self
            .history
            .modify_each(&mut self.scene.doc, &names, |id, g| {
                if let Some((_, c)) = new.iter().find(|(n, _)| n.0 == *id) {
                    *g = Geometry::Curve(c.clone());
                }
                Ok(())
            });
        // The numbers of the points left have changed.
        self.sel_points
            .retain(|(id, _)| new.iter().all(|(n, _)| n.0 != *id));
        r.map(drop).map_err(|e| format!("{NAME}: {e}"))
    }

    /// The control points that were selected when the command started: all or none.
    pub(super) fn remove_selected_points(&mut self) -> Changed {
        self.points_removed(NAME)
    }

    /// Delete (or Backspace) with control points picked (defect 2026-12-31): MEASURED
    /// reference help removecontrolpoint.htm "You can also select an existing control
    /// points and press Delete" and pointson.htm "they can be selected and deleted".
    /// Only the picked points go, the curve is rebuilt without them as ONE Undo step;
    /// the owning curve is never deleted. Non-curves are refused by name.
    pub(crate) fn delete_selected_points(&mut self) -> Changed {
        self.points_removed("Delete")
    }

    fn points_removed(&mut self, cmd: &str) -> Changed {
        if let Some(e) = self.edit_point_picked() {
            return self.curve_tool_end(format!("{cmd}: {e}"), false);
        }
        let mut picked: Vec<(hd::Id, Vec<usize>)> = Vec::new();
        for (id, k) in &self.sel_points {
            match picked.iter_mut().find(|(p, _)| p.0 == *id) {
                Some((_, points)) => points.push(*k),
                None => picked.push((hd::Id(*id), vec![*k])),
            }
        }
        let made: Result<Vec<_>, _> = picked
            .iter()
            .map(|(id, gone)| Ok((*id, self.without_points(*id, gone, cmd)?)))
            .collect();
        let made = match made {
            Ok(made) => made,
            Err((e, _)) => return self.curve_tool_end(e, false),
        };
        let (new, said): (Vec<_>, Vec<_>) = made
            .into_iter()
            .map(|(id, (c, said))| ((id, c), said))
            .unzip();
        match self.replace_curves(&new) {
            Ok(()) => self.curve_tool_end(said.join("\n"), true),
            Err(e) => self.curve_tool_end(e, false),
        }
    }

    /// The curve whose points are picked next: selected, so that its points are shown.
    pub(super) fn remove_point_begin(&mut self, id: hd::Id) -> Changed {
        self.crv_tool.as_mut().expect("running").first = Some(id);
        self.control_points_again(&id.0);
        let at = self.scene.doc.objects.iter().position(|o| o.id == id.0);
        self.scene.selected = at.into_iter().map(|k| k as u32).collect();
        self.ask_curve_tool();
        quiet()
    }

    /// The control point of the curve that is the nearest by `away` goes, as ONE Undo
    /// record; the loop then asks for the next one.
    pub(super) fn remove_point_near(&mut self, id: hd::Id, away: impl Fn(P3) -> f64) -> Changed {
        let nearest = self
            .document_control_points(&id.0)
            .into_iter()
            .map(away)
            .enumerate()
            .min_by(|(_, a), (_, b)| a.total_cmp(b));
        let (c, said) = match self.without_points(id, &[nearest.map_or(0, |n| n.0)], NAME) {
            Ok(made) => made,
            Err((e, true)) => return self.curve_tool_say(e, false),
            Err((e, false)) => return self.curve_tool_end(e, false),
        };
        match self.replace_curves(&[(id, c)]) {
            Ok(()) => self.curve_tool_say(said, true),
            Err(e) => self.curve_tool_end(e, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, typed};

    fn curve(a: &App, k: usize) -> NurbsCurve {
        match &a.scene.doc.objects[k].geometry {
            Geometry::Curve(c) => c.clone(),
            g => panic!("not a curve: {g:?}"),
        }
    }

    const CURVE: &str = "Curve\n0,0,0\n0,6,0\n6,6,0\n6,0,0\n9,-3,0\n12,0,0\n\n";

    fn said(a: &App) -> String {
        a.hud.cmd.transcript().join("\n")
    }

    fn removed(a: &App) -> f64 {
        let t = said(a);
        let at = t.rfind("the curve moved by ").expect(&t) + 19;
        t[at..].split(' ').next().unwrap().parse().unwrap()
    }

    fn count(a: &App, k: usize) -> usize {
        curve(a, k).cvs.len() / 4
    }

    /// Acceptance 1 and 4: one control point less, the largest deviation reported and not
    /// below the real one, and one Undo gives the curve back.
    #[test]
    fn remove_control_point_takes_one_away_and_says_how_far_the_curve_moved() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, CURVE);
        let before = curve(&a, 0);
        let id = a.scene.doc.objects[0].id_string();
        typed(&mut a, "RemoveControlPoint\n");
        assert_eq!(a.prompt(), "Select curve for control point removal:");
        typed(&mut a, &format!("{id}\n"));
        assert!(a.prompt().starts_with("Control point to remove."));
        assert_eq!(a.scene.selected, [0], "its points are shown");
        typed(&mut a, "6,5.5,0\n");
        let after = curve(&a, 0);
        assert_eq!(after.cvs.len(), before.cvs.len() - 4, "{}", said(&a));
        assert!(said(&a).contains("1 control point removed; 5 left; the curve moved by "));
        let (b, n) = (nurbs(&before).unwrap(), nurbs(&after).unwrap());
        let (t0, t1) = b.domain();
        assert_eq!(n.domain(), (t0, t1));
        let real = (0..=200)
            .map(|i| t0 + (t1 - t0) * f64::from(i) / 200.0)
            .map(|t| dist(b.point(t), n.point(t)))
            .fold(0.0, f64::max);
        let shown = removed(&a);
        assert!(real > 0.01 && shown >= real * 0.99999 && shown < 5.0 * real);
        assert_eq!(a.scene.selected, [0]);
        // The next point, in a step of its own. Enter ends the command.
        typed(&mut a, "9,-3,0\n");
        assert_eq!(count(&a, 0), 4);
        typed(&mut a, "\n");
        assert!(a.crv_tool.is_none());
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), after, "one Undo record each");
        typed(&mut a, "Undo\n");
        assert_eq!(curve(&a, 0), before);
    }

    /// Acceptance 2: a point that an inserted knot made goes and gives the curve back.
    #[test]
    fn remove_control_point_gives_an_inserted_point_back() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, CURVE);
        let first = curve(&a, 0);
        let id = a.scene.doc.objects[0].id_string();
        let t = 0.4 * first.knots[first.knots.len() - 1];
        let at = nurbs(&first).unwrap().point(t);
        typed(
            &mut a,
            &format!(
                "InsertControlPoint\nChangeShape=No\n{id}\n{},{},{}\n\n",
                at[0], at[1], at[2]
            ),
        );
        let more = curve(&a, 0);
        assert_eq!(more.cvs.len(), first.cvs.len() + 4, "{}", said(&a));
        let new = more
            .cvs
            .chunks(4)
            .find(|p| {
                first
                    .cvs
                    .chunks(4)
                    .all(|q| dist([p[0], p[1], p[2]], [q[0], q[1], q[2]]) > 0.1)
            })
            .unwrap()
            .to_vec();
        typed(
            &mut a,
            &format!(
                "RemoveControlPoint\n{id}\n{},{},{}\n\n",
                new[0], new[1], new[2]
            ),
        );
        let back = curve(&a, 0);
        assert!(removed(&a) < 1e-9, "{}", said(&a));
        assert_eq!(back.knots, first.knots);
        assert!(back
            .cvs
            .iter()
            .zip(&first.cvs)
            .all(|(x, y)| (x - y).abs() < 1e-9));
    }

    /// Acceptance 3 and the other refusals: by name, and nothing changes. One refused curve
    /// keeps the others too.
    #[test]
    fn remove_control_point_refuses_by_name() {
        let mut a = app();
        typed(&mut a, CURVE);
        typed(&mut a, "Polyline\n0,0,9\n2,1,9\n4,0,9\n6,1,9\n\n");
        let before = (curve(&a, 0), curve(&a, 1));
        let ids: Vec<_> = a.scene.doc.objects.iter().map(|o| o.id).collect();
        a.points_on = ids.clone();
        a.sel_points = vec![(ids[1], 1), (ids[0], 1), (ids[0], 2), (ids[0], 3)];
        typed(&mut a, "RemoveControlPoint\n");
        let t = said(&a);
        assert!(
            t.contains(
                "would keep 3 control points, but a curve of degree 3 needs 4; nothing changed"
            ),
            "{t}"
        );
        assert_eq!((curve(&a, 0), curve(&a, 1)), before);
        assert_eq!(a.sel_points.len(), 4, "still selected");
        a.sel_points.clear();
        // An end stays, and the command goes on.
        let id = a.scene.doc.objects[1].id_string();
        typed(&mut a, &format!("RemoveControlPoint\n{id}\n6,1,9\n"));
        assert!(said(&a).contains("hold its ends; nothing changed"));
        assert!(a.crv_tool.is_some());
        typed(&mut a, "2,1,9\n4,0,9\n0,0,9\n");
        assert_eq!(count(&a, 1), 2);
        assert!(said(&a).contains("would keep 1 control point, but a curve of degree 1 needs 2"));
        assert!(a.crv_tool.is_none(), "none is left to remove");
        // Not a curve.
        typed(&mut a, "Point\n1,2,0\n");
        let id = a.scene.doc.objects[2].id_string();
        typed(&mut a, &format!("RemoveControlPoint\n{id}\n1,2,0\n"));
        assert!(said(&a).contains("is not a curve; nothing changed"));
        assert!(a.crv_tool.is_none());
        // Periodic.
        let g = Geometry::Curve(NurbsCurve {
            order: 3,
            knots: (0..8).map(f64::from).collect(),
            cvs: [
                [0., 0.],
                [4., 0.],
                [4., 4.],
                [0., 4.],
                [-2., 2.],
                [0., 0.],
                [4., 0.],
            ]
            .iter()
            .flat_map(|p| [p[0], p[1], 0., 1.])
            .collect(),
            rational: false,
        });
        a.history.add(&mut a.scene.doc, g).unwrap();
        a.scene.rebuild();
        let id = a.scene.doc.objects[3].id_string();
        typed(&mut a, &format!("RemoveControlPoint\n{id}\n4,4,0\n"));
        assert!(said(&a).contains("is periodic; make it non-periodic first"));
        assert_eq!(count(&a, 3), 7);
    }

    /// Control points selected before the command, on two curves: all go in one Undo step.
    #[test]
    fn remove_control_point_takes_the_selected_points_in_one_step() {
        assert!(hd::opennurbs_available(), "this test must not skip");
        let mut a = app();
        typed(&mut a, CURVE);
        typed(&mut a, "Polyline\n0,0,9\n2,1,9\n4,0,9\n6,1,9\n\n");
        let before = (curve(&a, 0), curve(&a, 1));
        let ids: Vec<_> = a.scene.doc.objects.iter().map(|o| o.id).collect();
        a.points_on = ids.clone();
        a.sel_points = vec![(ids[1], 2), (ids[0], 4), (ids[0], 2)];
        typed(&mut a, "RemoveControlPoint\n");
        assert!(a.crv_tool.is_none());
        assert_eq!(count(&a, 0), 4, "{}", said(&a));
        let xs: Vec<f64> = curve(&a, 1).cvs.chunks(4).map(|p| p[0]).collect();
        assert_eq!(xs, [0., 2., 6.]);
        assert!(said(&a).contains("2 control points removed; 4 left"));
        assert!(said(&a).contains("1 control point removed; 3 left"));
        assert!(a.sel_points.is_empty(), "their numbers are old");
        typed(&mut a, "Undo\n");
        assert_eq!((curve(&a, 0), curve(&a, 1)), before, "one Undo step");
    }

    /// A click takes the control point drawn nearest to it, also above the construction
    /// plane. A selected curve is taken at once.
    #[test]
    fn remove_control_point_click_takes_the_nearest_point_on_screen() {
        let mut a = app();
        typed(&mut a, "Polyline\n0,0,9\n2,0,9\n4,0,9\n6,0,9\n8,0,9\n\n");
        typed(&mut a, "Line\n0,5,0\n9,5,0\n");
        a.scene.selected = vec![0, 1];
        typed(&mut a, "RemoveControlPoint\n");
        assert_eq!(a.scene.selected, [0], "its points are shown");
        assert!(a.prompt().starts_with("Control point to remove."));
        let (x, y) = crate::snap::project(a.scene.camera(), [4.4, 0.0, 9.0]).unwrap();
        a.click(x, y);
        // A changed object is listed last.
        assert_eq!(a.scene.selected, [1]);
        let xs: Vec<f64> = curve(&a, 1).cvs.chunks(4).map(|c| c[0]).collect();
        assert_eq!(xs, [0.0, 2.0, 6.0, 8.0], "{}", said(&a));
    }
}
